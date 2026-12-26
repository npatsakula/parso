//! A lexer and a grammar written as one: tokens, and rules that say
//! punctuation and keywords as the text they are.
//!
//! [`split`] is all there is of it: the lexer and the grammar that the
//! one description stands for, with a token for each piece of text a
//! rule says, the terminal that ties it to the grammar, and the words an
//! error calls it by.

use crate::bytes::{Action, Bytes};
use crate::grammar::{Alt, Choice, Grammar, Item, Named, Terminal};
use crate::lexer::{Comment, Expr, ExprKind, Let, Mode, Then, Token};
use crate::{Error, At};
use std::collections::{HashMap, HashSet};

/// The tokens of a parser: a lexer over text or over bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tokens {
    Text(crate::lexer::Lexer),
    Bytes(crate::bytes::Lexer),
}

/// A parser as it is written. The grammar's rules may say text,
/// [`Item::Text`], and name no `tokens` and no `terminal`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parser {
    pub tokens: Tokens,
    pub grammar: Grammar,
}

/// Statements to add to a parser: what a parser says, but for `ws` and
/// `start`, which are the parser's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub pos: At,
    pub lets: Vec<Let>,
    /// Tokens of the top level, after the parser's.
    pub tokens: Vec<Token>,
    /// A mode the parser has gets these tokens after its own; another
    /// is a new mode.
    pub modes: Vec<Mode>,
    pub keywords: bool,
    /// Comments after the parser's own.
    pub comments: Vec<Comment>,
    /// The rules, labels and `ignore`s. A rule the parser has gets the
    /// productions, and a tier of it, said by its name, those of the
    /// tier; another is a new rule.
    pub grammar: Grammar,
}

impl Parser {
    /// The parser with `more` added: what its text would be with the
    /// statements of `more` after its own, a rule or a mode said again
    /// being the one there is, longer.
    ///
    /// What is refused of the whole, an ambiguity, a rule nothing
    /// reaches, is said at `more`, the parser having been whole without
    /// it.
    pub fn extended(&self, more: &Extension) -> Result<Parser, Error> {
        let mut tokens = self.tokens.clone();
        let adds_tokens = !more.lets.is_empty() || !more.tokens.is_empty() || !more.modes.is_empty() || more.keywords || !more.comments.is_empty();
        match &mut tokens {
            Tokens::Bytes(_) if adds_tokens => {
                return Err(Error::new(more.pos, "a lexer over bytes is not extended: an extension of one is rules alone"));
            }
            Tokens::Bytes(_) => {}
            Tokens::Text(lexer) => {
                let twice = |name: &str, pos: At| Error::new(pos, format!("`{name}` is a token of the parser already"));
                lexer.pos = more.pos;
                lexer.lets.extend(more.lets.iter().cloned());
                for token in &more.tokens {
                    if lexer.tokens.iter().any(|own| own.name == token.name) {
                        return Err(twice(&token.name, token.pos));
                    }
                    lexer.tokens.push(token.clone());
                }
                for mode in &more.modes {
                    let Some(own) = lexer.modes.iter_mut().find(|own| own.name == mode.name) else {
                        lexer.modes.push(mode.clone());
                        continue;
                    };
                    if let Some(ws) = &mode.ws {
                        return Err(Error::new(ws.pos, format!("mode `{}` is the parser's, and so is what it skips", mode.name)));
                    }
                    for token in &mode.tokens {
                        if own.tokens.iter().any(|own| own.name == token.name) {
                            return Err(twice(&token.name, token.pos));
                        }
                        own.tokens.push(token.clone());
                    }
                }
                lexer.keywords |= more.keywords;
                lexer.comments.extend(more.comments.iter().cloned());
            }
        }
        let mut grammar = self.grammar.clone();
        grammar.pos = more.grammar.pos;
        if let Some(start) = &more.grammar.start {
            return Err(Error::new(start.pos, "an extension says no `start`: it is the parser's"));
        }
        if more.grammar.nesting.is_some() {
            return Err(Error::new(more.pos, "an extension says no `nesting`: it is the parser's"));
        }
        grammar.labels.extend(more.grammar.labels.iter().cloned());
        grammar.token_labels.extend(more.grammar.token_labels.iter().cloned());
        grammar.ignores.extend(more.grammar.ignores.iter().cloned());
        for rule in &more.grammar.rules {
            let Some(own) = grammar.rules.iter_mut().find(|own| own.name == rule.name) else {
                grammar.rules.push(rule.clone());
                continue;
            };
            for tier in &rule.tiers {
                let Some(name) = &tier.name else {
                    return Err(Error::new(rule.pos, format!("a tier of `{}`, a rule of the parser, is said by its name: `left name {{ … }}`", rule.name)));
                };
                let Some(into) = own.tiers.iter_mut().find(|own| own.name.as_ref().is_some_and(|own| own.name == name.name)) else {
                    return Err(Error::new(name.pos, format!("`{}` has no tier `{}`", rule.name, name.name)));
                };
                if into.assoc != tier.assoc {
                    return Err(Error::new(name.pos, format!("tier `{}` of `{}` is `{}`", name.name, rule.name, into.assoc.word())));
                }
                into.alts.extend(tier.alts.iter().cloned());
            }
            own.alts.extend(rule.alts.iter().cloned());
        }
        Ok(Parser { tokens, grammar })
    }
}

/// The two halves of a parser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Split {
    pub tokens: Tokens,
    pub grammar: Grammar,
    /// For each exact terminal of the grammar, what it stands for as an
    /// error shows it: the text a rule wrote, in quotes, or for a byte
    /// lexer the token's name.
    pub spelling: Vec<(char, String)>,
}

/// A piece of text a rule names as itself.
struct Lit {
    text: String,
    /// The token it is: one the lexer part declares as this text, or one
    /// made for it.
    token: Named,
    made: bool,
    /// Whether a rule writes it as its text, which takes it out of the
    /// other tokens that match it; a token said only by its name is not.
    written: bool,
    /// The grammar's exact terminal for it: the text itself when it is
    /// one character, a private-use character otherwise.
    ch: char,
}

struct Rewrite<'a> {
    lits: Vec<Lit>,
    /// Tokens the lexer part declares as one piece of text, by name: the
    /// text and where, the first declared of a name (the top level's
    /// before each mode's).
    declared: HashMap<&'a str, (&'a str, At)>,
    /// The first token declared as each text.
    declared_as: HashMap<&'a str, &'a str>,
    taken: HashSet<&'a str>,
    /// `lits` by token name, the made ones by text too, and the
    /// characters given: a grammar of many pieces of text looked in once
    /// each, and not along all made before it.
    named: HashMap<String, usize>,
    made: HashMap<String, usize>,
    chars: HashSet<char>,
}

impl<'a> Rewrite<'a> {
    fn new(declared: &'a [(String, String, At)], taken: &'a [String]) -> Self {
        let mut by_name = HashMap::new();
        let mut by_text = HashMap::new();
        for (name, text, at) in declared {
            by_name.entry(name.as_str()).or_insert((text.as_str(), *at));
            by_text.entry(text.as_str()).or_insert(name.as_str());
        }
        Rewrite {
            lits: Vec::new(),
            declared: by_name,
            declared_as: by_text,
            taken: taken.iter().map(String::as_str).collect(),
            named: HashMap::new(),
            made: HashMap::new(),
            chars: HashSet::new(),
        }
    }

    fn alts(&mut self, alts: &[Alt]) -> Vec<Alt> {
        alts.iter().map(|alt| Alt { items: self.items(&alt.items), ..alt.clone() }).collect()
    }

    /// A production with text and the names of declared text made
    /// terminals, sugar looked into.
    fn items(&mut self, items: &[Item]) -> Vec<Item> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(match item {
                Item::Text(text, pos) if !text.is_empty() => self.terminal(text, *pos, None),
                Item::Ref(name, pos) => match self.declared.get(name.as_str()) {
                    Some(&(text, _)) => self.terminal(text, *pos, Some(name)),
                    None => item.clone(),
                },
                Item::Opt(inner) => Item::Opt(self.items(inner)),
                Item::Rep { items, plus } => Item::Rep { items: self.items(items), plus: *plus },
                Item::Group(alts) => Item::Group(alts.iter().map(|alt| Choice { items: self.items(&alt.items), label: alt.label.clone() }).collect()),
                Item::Named(name, inner) => {
                    let mut inner = self.items(std::slice::from_ref(&**inner));
                    Item::Named(name.clone(), Box::new(inner.pop().expect("one item is one")))
                }
                Item::Sep { item, sep, plus, trailing } => {
                    let item = self.items(item);
                    Item::Sep { item, sep: self.items(sep), plus: *plus, trailing: *trailing }
                }
                Item::Text(..) | Item::Char(_) | Item::Tier(_) => item.clone(),
            });
        }
        out
    }

    /// The exact terminal for `text`. Said by a token's name it is that
    /// token's; said as text it is the first token declared as that
    /// text, or one made for it.
    fn terminal(&mut self, text: &str, pos: At, named: Option<&String>) -> Item {
        let declared = named.cloned().or_else(|| self.declared_as.get(text).map(|token| token.to_string()));
        // A declared token is where it was declared, a made one where
        // its text is first said.
        let declared = declared.map(|token| {
            let at = self.declared.get(token.as_str()).map_or(pos, |&(_, at)| at);
            Named { name: token, pos: at }
        });
        let found = match &declared {
            Some(token) => self.named.get(&token.name),
            None => self.made.get(text),
        };
        let found = found.copied();
        let at = match found {
            Some(at) => at,
            None => {
                let mut chars = text.chars();
                let ch = match (chars.next(), chars.next()) {
                    // Two tokens of two modes may be the one character.
                    (Some(only), None) if !self.chars.contains(&only) => only,
                    // The private use area, a character no text is written with.
                    _ => char::from_u32(0xE000 + self.lits.len() as u32).expect("in the private use area"),
                };
                let (token, made) = match declared {
                    Some(token) => (token, false),
                    None => (Named { name: self.name_for(text), pos }, true),
                };
                let at = self.lits.len();
                self.named.insert(token.name.clone(), at);
                if made {
                    self.made.insert(text.to_string(), at);
                }
                self.chars.insert(ch);
                self.lits.push(Lit { text: text.to_string(), token, made, written: false, ch });
                at
            }
        };
        self.lits[at].written |= named.is_none();
        Item::Char(self.lits[at].ch)
    }

    /// A token name for a piece of text: `true` is `True`, `+` is `Plus`,
    /// `->` is `MinusGt`, `1` is `N1`, and a name already taken gets a number.
    fn name_for(&self, text: &str) -> String {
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
        let free = |n: &str| !self.taken.contains(n) && !self.named.contains_key(n);
        (0..).map(|i| if i == 0 { base.clone() } else { format!("{base}{i}") }).find(|n| free(n)).expect("some number is free")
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

/// The name the token enum of a parser has, and its grammar.
pub const TOKENS: &str = "Token";
pub const GRAMMAR: &str = "grammar";

/// The lexer and the grammar a parser stands for.
///
/// A token that is one piece of text carries nothing a tree would keep,
/// and is an exact terminal of the grammar: by its text where a rule
/// says the text, and by its name. Text no token is declared as gets a
/// token made for it, named after the text, before every declared one:
/// where text a rule writes is also a word a named token matches, it is
/// taken out of that token; `keywords;` takes every token that is one
/// piece of text out of the others, as a lexer's does. A byte lexer's tokens have no text to be
/// named by, so one that is a literal is known by its name, and so is
/// its end token.
pub fn split(parser: &Parser) -> Result<Split, Error> {
    let source = &parser.grammar;
    // Tokens the lexer part declares as one piece of text: `Plus = "+";`.
    let literal = |token: &Token| {
        let text = match &token.expr.kind {
            ExprKind::Sym(c) => c.to_string(),
            // A word in any case is said by its text as written.
            ExprKind::Str(s) | ExprKind::Fold(s) => s.clone(),
            _ => return None,
        };
        Some((token.name.clone(), text, token.pos))
    };
    let (declared, mut taken, moded): (Vec<(String, String, At)>, Vec<String>, bool) = match &parser.tokens {
        Tokens::Text(lexer) => {
            let modes = lexer.modes.iter().flat_map(|mode| &mode.tokens);
            let declared = lexer.tokens.iter().chain(modes.clone()).filter_map(literal).collect();
            let made = Comment::tokens(&lexer.comments).into_iter().map(|(name, _)| name);
            let taken = lexer.tokens.iter().map(|token| token.name.clone()).chain(made).collect();
            // A lexer with modes has no cursor that pulls: its tokens
            // come whole, and so does the tree.
            let moded = !lexer.modes.is_empty() || lexer.tokens.iter().any(|token| token.then != Then::Stay)
                || lexer.comments.iter().any(|comment| comment.close.is_none());
            (declared, taken, moded)
        }
        Tokens::Bytes(lexer) => {
            let plain = |token: &&crate::bytes::Token| {
                !token.top && matches!(&token.forms[..], [form] if form.action == Action::Plain && matches!(form.header, Bytes::Text(_)))
            };
            let named = |name: &String, pos: At| (name.clone(), name.clone(), pos);
            let tokens = lexer.tokens.iter().filter(plain).map(|token| named(&token.name, token.pos));
            // `end Name;`: a token of no bytes, exact.
            let declared = tokens.chain(lexer.end.iter().map(|end| named(&end.name, end.pos))).collect();
            (declared, lexer.tokens.iter().map(|token| token.name.clone()).collect(), false)
        }
    };
    taken.extend(declared.iter().map(|(token, _, _)| token.clone()));

    // The rules, with each piece of text and each name of a declared one
    // turned into the exact terminal it stands for.
    let mut cx = Rewrite::new(&declared, &taken);
    let mut rules = Vec::with_capacity(source.rules.len());
    for rule in &source.rules {
        let tiers = rule.tiers.iter().map(|tier| crate::grammar::Tier { alts: cx.alts(&tier.alts), ..tier.clone() }).collect();
        rules.push(crate::grammar::Rule { tiers, alts: cx.alts(&rule.alts), ..rule.clone() });
    }
    let lits = cx.lits;

    let bytes = matches!(parser.tokens, Tokens::Bytes(_));
    let shown = |text: &str| if bytes { text.to_string() } else { format!("'{text}'") };
    // `label Name = "words";` for a token that is one literal: the
    // words are its terminal's, which the grammar knows by a character.
    let lit_names: HashSet<&str> = lits.iter().map(|l| l.token.name.as_str()).collect();
    let is_lit = |token: &String| lit_names.contains(token.as_str());
    let mut said: HashMap<&str, &String> = HashMap::new();
    for (token, words) in source.token_labels.iter().filter(|(token, _)| is_lit(token)) {
        said.entry(token.as_str()).or_insert(words);
    }
    let mut labels = Vec::with_capacity(lits.len() + source.labels.len());
    for lit in &lits {
        // An error names a terminal by the words a `label` gives its
        // token, or else by its text, in quotes as it is written, or a
        // byte lexer's by its token's name.
        let words = match said.get(lit.token.name.as_str()) {
            Some(words) => (*words).clone(),
            None => shown(&lit.text),
        };
        labels.push((lit.ch, words));
    }
    labels.extend(source.labels.iter().cloned());

    let made = lits.iter().filter(|l| l.made);
    let tokens = match &parser.tokens {
        Tokens::Text(lexer) => {
            // Text before names: where a keyword is also a word a named
            // token matches, the keyword is the one declared first.
            let mut tokens: Vec<Token> = made
                .map(|l| Token {
                    name: l.token.name.clone(),
                    pos: l.token.pos,
                    expr: Expr { pos: l.token.pos, kind: ExprKind::Str(l.text.clone()) },
                    then: Then::Stay,
                })
                .collect();
            tokens.extend(lexer.tokens.iter().cloned());
            let mut lexer = crate::lexer::Lexer { name: TOKENS.to_string(), tokens, ..lexer.clone() };
            // Without `keywords;`, the text a rule writes is taken out of
            // the tokens that match it, and no other token: two declared
            // tokens that both match some text are refused as a lexer's.
            if !lexer.keywords {
                let written: HashSet<&str> = lits.iter().filter(|l| l.written).map(|l| l.token.name.as_str()).collect();
                crate::lexer::take_out(&mut lexer, &|token| written.contains(token.name.as_str()))?;
            }
            Tokens::Text(lexer)
        }
        Tokens::Bytes(lexer) => {
            if let Some(text) = made.clone().next() {
                return Err(Error::new(
                    text.token.pos,
                    "expected bytes: `0xC0`, `b'a'`, `b\"text\"`, a class in `[…]` or `any`; text in quotes is a char lexer's",
                ));
            }
            Tokens::Bytes(crate::bytes::Lexer { name: TOKENS.to_string(), ..lexer.clone() })
        }
    };
    // What a comment makes no rule sees.
    let mut ignores = source.ignores.clone();
    if let Tokens::Text(lexer) = &parser.tokens {
        ignores.extend(Comment::tokens(&lexer.comments).into_iter().map(|(name, pos)| Named { name, pos }));
    }
    let grammar = Grammar {
        name: GRAMMAR.to_string(),
        tokens: Some(Named { name: "token".to_string(), pos: source.pos }),
        ast: Some(source.pos),
        ast_spans: true,
        // A reader goes by the lexer's kinds, which a grammar is tied
        // to by its tokens: it has one where none of them is a literal.
        reader: (!moded).then_some(source.pos),
        terminals: lits.iter().map(|l| Terminal { exact: l.ch, token: l.token.clone() }).collect(),
        labels,
        token_labels: source.token_labels.iter().filter(|(token, _)| !is_lit(token)).cloned().collect(),
        rules,
        ignores,
        ..source.clone()
    };
    let spelling = lits.iter().map(|l| (l.ch, shown(&l.text))).collect();
    Ok(Split { tokens, grammar, spelling })
}
