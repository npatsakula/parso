//! `parser!`: a lexer and a grammar written as one, for whoever wants a
//! parser and not the two halves of one.
//!
//! ```text
//! parser! {
//!     pub calc {
//!         ws  = [' ' '\n'];
//!         Num = ['0'..='9']+;
//!         start expr;
//!         rule expr {
//!             expr "+" Num = "add",
//!             Num          = "num",
//!         }
//!     }
//! }
//! ```
//!
//! It is `lexer!` and `grammar!` and nothing of its own beyond what they
//! can't do apart, neither seeing the other: a rule writes punctuation
//! and keywords as the text they are, `"+"`, `"true"`, and the token for
//! each, the `terminal` line that ties it to the grammar and the words an
//! error calls it by are made here. The statements are split by how they
//! begin, `Name = …;` to the lexer and a keyword to the grammar, and each
//! half is then expanded by the macro it belongs to, so every check and
//! every tier is theirs. `ast;` is always on, and with it `parse`.
//!
//! A language is written the same way (docs/languages.md): `mode`s for
//! strings with expressions in them, `ignore` for comments, a keyword as
//! the word it is beside the token for names, and a rule's operators in
//! `left`, `right` and `none` tiers.

use proc_macro2::{Delimiter, Group, Ident, Literal, Span, TokenStream as TokenStream2, TokenTree};
use quote::{quote, quote_spanned};

/// The two halves, ready for `lexer!` and `grammar!`.
pub(crate) struct Lowered {
    pub vis: TokenStream2,
    pub name: Ident,
    pub lexer: TokenStream2,
    pub grammar: TokenStream2,
    /// `bytes` before the name: the lexer half is a byte lexer.
    pub bytes: bool,
    /// The grammar half has `reader;`, which a grammar with a literal
    /// token in it gets.
    pub reader: bool,
    /// What each exact terminal of the grammar half stands for, as an
    /// error shows it.
    pub spelling: Vec<(char, String)>,
}

/// A piece of text a rule names as itself.
struct Lit {
    text: String,
    /// The token it is: one the lexer part declares as this text, or one
    /// made for it.
    token: Ident,
    made: bool,
    /// The grammar's exact terminal for it: the text itself when it is
    /// one character, a private-use character otherwise.
    ch: char,
}

const GRAMMAR_WORDS: [&str; 12] = ["start", "rule", "label", "skip", "choose", "ignore", "nesting", "tables", "steps", "ast", "reader", "terminal"];

/// A parser's statements, each sent to the half it is of, and nothing
/// yet made of them.
pub(crate) struct Halves {
    pub vis: TokenStream2,
    pub name: Ident,
    /// `bytes` before the name: the lexer half is a byte lexer.
    pub bytes: bool,
    lexer: Vec<Vec<TokenTree>>,
    grammar: Vec<Vec<TokenTree>>,
    rules: Vec<Vec<TokenTree>>,
    /// Tokens the lexer part declares as one piece of text: `Plus = "+";`.
    declared: Vec<(Ident, String)>,
}

impl Halves {
    /// The lexer as `lexer!` reads one, and the grammar as `grammar!`
    /// does but for the text in its rules.
    pub(crate) fn sources(&self) -> (TokenStream2, TokenStream2) {
        let stream = |statements: &[Vec<TokenTree>]| -> TokenStream2 { statements.iter().flatten().cloned().collect() };
        let (lexer, grammar, rules) = (stream(&self.lexer), stream(&self.grammar), stream(&self.rules));
        let (token_enum, grammar_name) = (Ident::new("Token", self.name.span()), Ident::new("grammar", self.name.span()));
        let lexer = match self.bytes {
            true => quote! { pub bytes #token_enum { #lexer } },
            false => quote! { pub #token_enum { #lexer } },
        };
        (lexer, quote! { #grammar_name { #grammar #rules } })
    }
}

pub(crate) fn halves(input: TokenStream2) -> syn::Result<Halves> {
    let tokens: Vec<TokenTree> = input.into_iter().collect();
    let at = tokens
        .iter()
        .position(|t| matches!(t, TokenTree::Group(g) if g.delimiter() == Delimiter::Brace))
        .filter(|at| *at > 0 && *at + 1 == tokens.len());
    let (Some(at), Some(TokenTree::Ident(name))) = (at, at.and_then(|at| tokens.get(at - 1))) else {
        return Err(syn::Error::new(Span::call_site(), "expected `name { … }` or `pub name { … }`"));
    };
    // `bytes` before the name: a byte lexer, its tokens named in rules
    // and never written as text.
    let bytes = at >= 2 && matches!(&tokens[at - 2], TokenTree::Ident(i) if i == "bytes");
    let vis: TokenStream2 = tokens[..at - 1 - usize::from(bytes)].iter().cloned().collect();
    let TokenTree::Group(body) = &tokens[at] else { unreachable!("found as a group") };

    // Statements end at `;`, but for `rule name { … }`, which ends at its
    // braces, as a `mode name { … }` does, to be refused by name below.
    let mut statements: Vec<Vec<TokenTree>> = Vec::new();
    let mut current: Vec<TokenTree> = Vec::new();
    for t in body.stream() {
        let is_rule = matches!(current.first(), Some(TokenTree::Ident(kw)) if kw == "rule" || (kw == "mode" && current.len() == 2));
        let ends = match &t {
            TokenTree::Punct(p) => p.as_char() == ';',
            TokenTree::Group(g) => is_rule && g.delimiter() == Delimiter::Brace,
            _ => false,
        };
        current.push(t);
        if ends {
            statements.push(std::mem::take(&mut current));
        }
    }
    if let Some(stray) = current.first() {
        return Err(syn::Error::new(stray.span(), "this statement has no `;` to end it"));
    }

    let (mut lexer, mut grammar, mut rules) = (Vec::new(), Vec::new(), Vec::new());
    // Tokens the lexer part declares as one piece of text: `Plus = "+";`.
    let mut declared: Vec<(Ident, String)> = Vec::new();
    for s in statements {
        match s.first() {
            // A mode's tokens are the lexer's, and one that is a piece of
            // text is a terminal by its name as one outside a mode is.
            Some(TokenTree::Ident(kw)) if kw == "mode" && !bytes => {
                if let Some(TokenTree::Group(body)) = s.last() {
                    let mut line: Vec<TokenTree> = Vec::new();
                    for t in body.stream() {
                        let ends = matches!(&t, TokenTree::Punct(p) if p.as_char() == ';');
                        line.push(t);
                        if ends {
                            declared.extend(literal_token(&line));
                            line.clear();
                        }
                    }
                }
                lexer.push(s);
            }
            Some(TokenTree::Ident(kw)) if kw == "terminal" || kw == "tokens" => {
                return Err(syn::Error::new(kw.span(), format!("`{kw}` is `grammar!`'s: here a rule names a token by its name or by its text")));
            }
            Some(TokenTree::Ident(kw)) if kw == "rule" => rules.push(s),
            // Both are always on, and may be written.
            Some(TokenTree::Ident(kw)) if kw == "ast" || kw == "reader" => {}
            Some(TokenTree::Ident(kw)) if GRAMMAR_WORDS.iter().any(|w| kw == w) => grammar.push(s),
            // A byte lexer's `end Name;`: a token of no bytes, exact.
            Some(TokenTree::Ident(kw)) if bytes && kw == "end" => {
                if let Some(TokenTree::Ident(named)) = s.get(1) {
                    declared.push((named.clone(), named.to_string()));
                }
                lexer.push(s);
            }
            Some(TokenTree::Ident(token)) => {
                // A token that is one literal carries nothing a tree
                // would keep. Bytes have no text to be named by in a
                // rule, so such a token is known by its name.
                if bytes {
                    if let [_, TokenTree::Punct(eq), text, TokenTree::Punct(_)] = s.as_slice()
                        && eq.as_char() == '='
                        && is_byte_literal(text)
                    {
                        declared.push((token.clone(), token.to_string()));
                    }
                } else {
                    declared.extend(literal_token(&s));
                }
                lexer.push(s);
            }
            Some(other) => return Err(syn::Error::new(other.span(), "expected a token `Name = …;` or one of `start`, `rule`, `label`, `skip`, `choose`, `steps`")),
            None => {}
        }
    }
    Ok(Halves { vis, name: name.clone(), bytes, lexer, grammar, rules, declared })
}

pub(crate) fn lower(input: TokenStream2) -> syn::Result<Lowered> {
    let Halves { vis, name, bytes, lexer, mut grammar, rules, declared } = halves(input)?;
    // A word in any case is a token's, and no rule's text.
    if let Some(span) = rules.iter().find_map(|rule| folded(rule.iter().cloned().collect())) {
        return Err(syn::Error::new(span, parso_dsl::lexer::FOLDED_IN_RULE));
    }
    // `comment …;`: the tokens it makes no rule sees.
    let (comments, comment_at) = comments_of(&lexer);
    let made_by_comments: Vec<String> = parso_dsl::lexer::Comment::tokens(&comments).into_iter().map(|(name, _)| name).collect();
    if let (false, Some(at)) = (made_by_comments.is_empty(), comment_at) {
        let names = made_by_comments.iter().map(|name| Ident::new(name, at));
        grammar.push(quote_spanned! { at => ignore #(#names),*; }.into_iter().collect());
    }
    // The rules, with each piece of text and each name of a declared one
    // turned into the exact terminal it stands for.
    let mut lits: Vec<Lit> = Vec::new();
    let taken: Vec<String> = lexer
        .iter()
        .filter_map(|s| match s.first() {
            Some(TokenTree::Ident(i)) => Some(i.to_string()),
            _ => None,
        })
        .chain(declared.iter().map(|(token, _)| token.to_string()))
        .chain(made_by_comments.iter().cloned())
        .collect();
    let mut cx = Rewrite { lits: &mut lits, declared: &declared, taken: &taken };
    let rules: Vec<TokenStream2> = rules
        .into_iter()
        .map(|rule| rule.into_iter().map(|t| match t {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => regroup(&g, cx.sequence(g.stream(), true)),
            other => other,
        }).collect())
        .collect();

    let made = lits.iter().filter(|l| l.made).map(|l| {
        let (token, text) = (&l.token, &l.text);
        quote! { #token = #text; }
    });
    // `label Name = "words";` for a token that is one literal: the
    // words are its terminal's, which `grammar!` knows by a character.
    let mut said: Vec<(String, TokenTree)> = Vec::new();
    grammar.retain(|s| match s.as_slice() {
        [TokenTree::Ident(kw), TokenTree::Ident(token), TokenTree::Punct(_), words, TokenTree::Punct(_)]
            if kw == "label" && lits.iter().any(|l| l.token == *token) =>
        {
            said.push((token.to_string(), words.clone()));
            false
        }
        _ => true,
    });
    let terminals = lits.iter().map(|l| {
        let (ch, token) = (l.ch, &l.token);
        // An error names a terminal by the words a `label` gives its
        // token, or else by its text, in quotes as it is written, or a
        // byte lexer's by its token's name.
        let words = match said.iter().find(|(named, _)| l.token == named) {
            Some((_, words)) => quote! { #words },
            None => {
                let words = if bytes { l.text.clone() } else { format!("'{}'", l.text) };
                quote! { #words }
            }
        };
        quote! { terminal #ch = #token; label #ch = #words; }
    });
    // A lexer with modes has no cursor that pulls: its tokens come
    // whole, and so does the tree.
    let line_comment = comments.iter().any(|comment| comment.close.is_none());
    let moded = line_comment || lexer.iter().any(|s: &Vec<TokenTree>| {
        matches!(s.first(), Some(TokenTree::Ident(kw)) if kw == "mode")
            || s.windows(2).any(|w| matches!(w, [TokenTree::Punct(a), TokenTree::Punct(b)] if a.as_char() == '=' && b.as_char() == '>'))
    });
    let lexer_statements = lexer.into_iter().map(|s| s.into_iter().collect::<TokenStream2>());
    let grammar_statements = grammar.into_iter().map(|s| s.into_iter().collect::<TokenStream2>());
    let (token_enum, grammar_name) = (Ident::new("Token", name.span()), Ident::new("grammar", name.span()));
    // A reader goes by the lexer's kinds, which a grammar is tied to by
    // its tokens: `reader;` says so where none of them is a literal.
    let reader = (!moded).then(|| quote! { reader; });
    let spelling = lits.iter().map(|l| (l.ch, if bytes { l.text.clone() } else { format!("'{}'", l.text) })).collect();
    Ok(Lowered {
        spelling,
        vis,
        name,
        // Text before names: where a keyword is also a word a named token
        // matches, the keyword is the one declared first.
        lexer: if bytes {
            quote! { pub bytes #token_enum { #(#made)* #(#lexer_statements)* } }
        } else {
            quote! { pub #token_enum { keywords; #(#made)* #(#lexer_statements)* } }
        },
        bytes,
        reader: reader.is_some(),
        grammar: quote! {
            #grammar_name {
                tokens token;
                ast spans;
                #reader
                #(#terminals)*
                #(#grammar_statements)*
                #(#rules)*
            }
        },
    })
}

/// Where a string or a character with the suffix `i` is, groups looked
/// into.
fn folded(stream: TokenStream2) -> Option<Span> {
    stream.into_iter().find_map(|t| match t {
        TokenTree::Group(g) => folded(g.stream()),
        TokenTree::Literal(_) => match syn::parse2::<syn::Lit>(t.clone().into()).ok()? {
            syn::Lit::Str(s) if s.suffix() == "i" => Some(s.span()),
            syn::Lit::Char(c) if c.suffix() == "i" => Some(c.span()),
            _ => None,
        },
        _ => None,
    })
}

/// The `comment "…";` and `comment "…" "…";` statements of a lexer, and
/// where the first is.
fn comments_of(lexer: &[Vec<TokenTree>]) -> (Vec<parso_dsl::lexer::Comment>, Option<Span>) {
    let (mut comments, mut at) = (Vec::new(), None);
    for s in lexer {
        let (open, close) = match s.as_slice() {
            [TokenTree::Ident(kw), open, TokenTree::Punct(_)] if kw == "comment" => (open, None),
            [TokenTree::Ident(kw), open, close, TokenTree::Punct(_)] if kw == "comment" => (open, Some(close)),
            _ => continue,
        };
        let (Some(open), close) = (text_of(open), close.map(text_of)) else { continue };
        if close.as_ref().is_some_and(Option::is_none) {
            continue;
        }
        at = at.or(Some(s[0].span()));
        comments.push(parso_dsl::lexer::Comment { pos: parso_dsl::Pos(0), open, close: close.flatten() });
    }
    (comments, at)
}

/// `Name = "text";` or `Name = "text" => push mode;`: a token that is
/// one piece of text, and the text.
fn literal_token(line: &[TokenTree]) -> Option<(Ident, String)> {
    let [TokenTree::Ident(token), TokenTree::Punct(eq), text, rest @ ..] = line else { return None };
    let plain = matches!(rest, [TokenTree::Punct(_)]);
    let then = matches!(rest, [TokenTree::Punct(a), TokenTree::Punct(b), ..] if a.as_char() == '=' && b.as_char() == '>');
    (eq.as_char() == '=' && (plain || then)).then(|| text_of(text)).flatten().map(|text| (token.clone(), text))
}

fn regroup(like: &Group, stream: TokenStream2) -> TokenTree {
    let mut g = Group::new(like.delimiter(), stream);
    g.set_span(like.span());
    TokenTree::Group(g)
}

/// Whether a token's whole expression is one byte or one string of them.
fn is_byte_literal(t: &TokenTree) -> bool {
    let TokenTree::Literal(_) = t else { return false };
    matches!(
        syn::parse2::<syn::Lit>(t.clone().into()),
        Ok(syn::Lit::Byte(_) | syn::Lit::ByteStr(_) | syn::Lit::Int(_))
    )
}

/// The text of a string or character literal.
fn text_of(t: &TokenTree) -> Option<String> {
    let TokenTree::Literal(_) = t else { return None };
    match syn::parse2::<syn::Lit>(t.clone().into()).ok()? {
        syn::Lit::Str(s) => Some(s.value()),
        syn::Lit::Char(c) => Some(c.value().to_string()),
        _ => None,
    }
}

struct Rewrite<'a> {
    lits: &'a mut Vec<Lit>,
    declared: &'a [(Ident, String)],
    taken: &'a [String],
}

impl Rewrite<'_> {
    /// A rule's tokens with text made terminals. At the top of a rule
    /// the string after `=` is a production's label and stays.
    fn sequence(&mut self, stream: TokenStream2, top: bool) -> TokenStream2 {
        let mut out = Vec::new();
        let mut after_eq = false;
        let tokens: Vec<TokenTree> = stream.into_iter().collect();
        for (at, t) in tokens.iter().cloned().enumerate() {
            // A group's alternatives are labelled as a rule's productions are.
            let label = after_eq;
            after_eq = matches!(&t, TokenTree::Punct(p) if p.as_char() == '=');
            // `name:item`: the name stays a name.
            let field = matches!(&t, TokenTree::Ident(_))
                && matches!(tokens.get(at + 1), Some(TokenTree::Punct(p)) if p.as_char() == ':' && p.spacing() == proc_macro2::Spacing::Alone);
            if field {
                out.push(t);
                continue;
            }
            let _ = top;
            out.push(match t {
                // A tier's braces hold productions as the rule's do.
                TokenTree::Group(g) => {
                    let top = top && g.delimiter() == Delimiter::Brace;
                    regroup(&g, self.sequence(g.stream(), top))
                }
                TokenTree::Literal(_) if !label => match text_of(&t) {
                    Some(text) if !text.is_empty() => self.terminal(&text, t.span(), None),
                    _ => t,
                },
                TokenTree::Ident(id) => match self.declared.iter().find(|(d, _)| *d == id) {
                    Some((_, text)) => self.terminal(&text.clone(), id.span(), Some(&id)),
                    None => TokenTree::Ident(id),
                },
                other => other,
            });
        }
        out.into_iter().collect()
    }

    /// The exact terminal for `text`, as the character literal `grammar!`
    /// reads. Said by a token's name it is that token's; said as text it
    /// is the first token declared as that text, or one made for it.
    fn terminal(&mut self, text: &str, span: Span, named: Option<&Ident>) -> TokenTree {
        let declared = named.cloned().or_else(|| self.declared.iter().find(|(_, t)| t == text).map(|(token, _)| token.clone()));
        let found = match &declared {
            Some(token) => self.lits.iter().position(|l| l.token == *token),
            None => self.lits.iter().position(|l| l.made && l.text == text),
        };
        let at = match found {
            Some(at) => at,
            None => {
                let mut chars = text.chars();
                let ch = match (chars.next(), chars.next()) {
                    // Two tokens of two modes may be the one character.
                    (Some(only), None) if !self.lits.iter().any(|l| l.ch == only) => only,
                    // The private use area, a character no text is written with.
                    _ => char::from_u32(0xE000 + self.lits.len() as u32).expect("in the private use area"),
                };
                let (token, made) = match declared {
                    Some(token) => (token, false),
                    None => (self.name_for(text, span), true),
                };
                self.lits.push(Lit { text: text.to_string(), token, made, ch });
                self.lits.len() - 1
            }
        };
        let mut lit = Literal::character(self.lits[at].ch);
        lit.set_span(span);
        TokenTree::Literal(lit)
    }

    /// A token name for a piece of text: `true` is `True`, `+` is `Plus`,
    /// `->` is `MinusGt`, and a name already taken gets a number.
    fn name_for(&self, text: &str, span: Span) -> Ident {
        let word = text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !text.starts_with(|c: char| c.is_ascii_digit());
        let base: String = if word {
            text.split('_').filter(|p| !p.is_empty()).map(|p| p[..1].to_ascii_uppercase() + &p[1..]).collect()
        } else {
            text.chars().map(punct_name).collect()
        };
        // A name is no number: `1` is `N1`.
        let base = match base.chars().next() {
            None => "Lit".to_string(),
            Some(digit) if digit.is_ascii_digit() => format!("N{base}"),
            Some(_) => base,
        };
        let free = |n: &str| !self.taken.iter().any(|t| t == n) && !self.lits.iter().any(|l| l.token == n);
        let name = (0..).map(|i| if i == 0 { base.clone() } else { format!("{base}{i}") }).find(|n| free(n)).expect("some number is free");
        Ident::new(&name, span)
    }
}

fn punct_name(c: char) -> String {
    let name = match c {
        '+' => "Plus", '-' => "Minus", '*' => "Star", '/' => "Slash", '%' => "Percent",
        '(' => "LParen", ')' => "RParen", '[' => "LBracket", ']' => "RBracket", '{' => "LBrace", '}' => "RBrace",
        ',' => "Comma", ':' => "Colon", ';' => "Semi", '.' => "Dot", '=' => "Eq", '<' => "Lt", '>' => "Gt",
        '!' => "Bang", '?' => "Question", '&' => "Amp", '|' => "Pipe", '^' => "Caret", '~' => "Tilde",
        '@' => "At", '#' => "Hash", '$' => "Dollar", '\\' => "Backslash", '"' => "Quote", '\'' => "Apostrophe",
        '`' => "Backtick", '_' => "Underscore",
        c if c.is_ascii_alphanumeric() => return c.to_ascii_uppercase().to_string(),
        c => return format!("U{:X}", c as u32),
    };
    name.to_string()
}

/// The module both halves go in, with the tree and `parse` at its top.
pub(crate) fn wrap(
    vis: &TokenStream2,
    name: &Ident,
    lexer: TokenStream2,
    grammar: TokenStream2,
    whole: bool,
    reader: bool,
    dsl: Option<&str>,
) -> TokenStream2 {
    let dsl = dsl.map(|text| crate::dsl_const("parser", text));
    let module = Ident::new(&name.to_string(), name.span());
    let uses = if whole {
        let reader = reader.then(|| quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::Reader;
        });
        quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::ast::*;
            #reader
        }
    } else {
        TokenStream2::new()
    };
    quote! {
        #vis mod #module {
            #dsl
            #lexer
            #grammar
            #uses
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(ts: &TokenStream2) -> String {
        ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// A byte parser: a token that is one literal, and the end token,
    /// are exact terminals by their names; the rest are payloads.
    #[test]
    fn a_byte_parser_names_its_literal_tokens_as_exact_terminals() {
        let l = lower(quote! {
            pub bytes mp {
                Nil = 0xC0;
                Int = [0x00..=0x7F];
                List = [0x90..=0x9F] items(tag & 0x0F);
                end End;
                start value;
                rule value {
                    Nil = "nil",
                    Int = "int",
                    List value* End = "list",
                }
            }
        })
        .unwrap();
        assert!(l.bytes);
        assert_eq!(flat(&l.vis), "pub");
        let (lexer, grammar) = (flat(&l.lexer), flat(&l.grammar));
        assert!(lexer.starts_with("pub bytes Token { Nil = 0xC0 ;"), "{lexer}");
        assert!(lexer.contains("end End ;"), "{lexer}");
        assert!(grammar.contains("terminal '\\u{e000}' = Nil ; label '\\u{e000}' = \"Nil\" ;"), "{grammar}");
        assert!(grammar.contains("terminal '\\u{e001}' = End ; label '\\u{e001}' = \"End\" ;"), "{grammar}");
        assert!(grammar.contains("'\\u{e000}' = \"nil\" , Int = \"int\" , List value * '\\u{e001}' = \"list\""), "{grammar}");
    }

    /// A byte parser none of whose tokens is a literal has a reader
    /// all the same: its payloads tie it to the lexer's kinds.
    #[test]
    fn a_byte_parser_of_payloads_alone_has_a_reader() {
        let l = lower(quote! {
            pub bytes wire {
                Varint = [0x08 0x10] [0x00..=0x7F];
                Len = [0x0A 0x12] bytes(u8);
                start message;
                choose field;
                rule message { field* = "message" }
                rule field { Varint = "varint", Len = "len" }
            }
        })
        .unwrap();
        assert!(l.reader);
        let grammar = flat(&l.grammar);
        assert!(grammar.contains("tokens token ; ast spans ; reader ;") && !grammar.contains("terminal"), "{grammar}");
        let out = crate::expand_grammar(syn::parse2(l.grammar).unwrap()).to_string();
        assert!(out.contains("fn peek_field") && !out.contains("compile_error"), "{out}");
    }

    #[test]
    fn text_in_a_rule_is_a_token_a_terminal_and_a_label() {
        let l = lower(quote! {
            pub calc {
                ws = [' '];
                Num = ['0'..='9']+;
                Minus = "-";
                start expr;
                label Num = "a number";
                rule expr {
                    expr "+" expr = "add",
                    Minus expr = "neg",
                    "(" sep(expr, ",") ')' = "list",
                    ("true" | "false" | "->") = "word",
                    Num = "+",
                }
            }
        })
        .unwrap();
        assert_eq!(flat(&l.vis), "pub");
        assert_eq!(l.name, "calc");
        let lexer = flat(&l.lexer);
        // Made tokens first, in the order the rules name them; a declared
        // one is not made again.
        assert!(lexer.starts_with("pub Token { keywords ; Plus = \"+\" ; LParen = \"(\" ; Comma = \",\" ; RParen = \")\" ; True = \"true\" ; False = \"false\" ; MinusGt = \"->\" ; ws = [' '] ; Num ="), "{lexer}");
        assert_eq!(lexer.matches("Minus =").count(), 1, "{lexer}");
        let grammar = flat(&l.grammar);
        assert!(grammar.starts_with("grammar { tokens token ; ast spans ; reader ; terminal '+' = Plus ; label '+' = \"'+'\" ; terminal '-' = Minus ;"), "{grammar}");
        // A piece of text longer than a character gets a private one, and
        // an error still calls it by its text.
        assert!(grammar.contains("terminal '\\u{e005}' = True ; label '\\u{e005}' = \"'true'\" ;"), "{grammar}");
        assert!(grammar.contains("start expr ; label Num = \"a number\" ;"), "{grammar}");
        // The label after `=` stays text, the name of a declared literal
        // becomes its terminal, and sugar is looked into.
        assert!(grammar.contains("rule expr { expr '+' expr = \"add\" , '-' expr = \"neg\" , '(' sep (expr , ',') ')' = \"list\" ,"), "{grammar}");
        assert!(grammar.contains("Num = \"+\" ,"), "{grammar}");
    }

    #[test]
    fn a_made_name_steps_aside_for_a_declared_one() {
        let l = lower(quote! {
            g { ws = [' ']; True = ['a'..='z']+; start s; rule s { "true" True = "s", } }
        })
        .unwrap();
        assert!(flat(&l.lexer).starts_with("pub Token { keywords ; True1 = \"true\" ; ws"), "{}", flat(&l.lexer));
    }

    #[test]
    fn what_is_not_a_parser_is_refused_by_name() {
        let refused = |ts: TokenStream2| lower(ts).err().expect("refused").to_string();
        assert!(refused(quote! { 1 + 2 }).contains("expected `name { … }`"));
        assert!(refused(quote! { g { ws = [' '] } }).contains("no `;`"));
        assert!(refused(quote! { g { terminal '+' = Plus; } }).contains("`terminal` is `grammar!`'s"));
    }
}
