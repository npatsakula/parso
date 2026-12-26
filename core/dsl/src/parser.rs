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
use crate::{Error, At, Pos};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The tokens of a parser: a lexer over text or over bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tokens {
    Text(crate::lexer::Lexer),
    Bytes(crate::bytes::Lexer),
}

/// A parser a description included by a `use`, as the whole reports
/// what is refused in it: its rules and tokens are a sub-language of
/// the includer's, and their places are of its own text, which a
/// refusal is drawn over the includer's at the `use` that included it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    /// The alias the rules and tokens are under: `d`, its rule `stamp`
    /// `d_stamp`, its token `Num` `DNum`.
    pub alias: String,
    /// The mode its tokens join, where the `use` named one:
    /// `use date as d in tpl;`.
    pub mode: Option<String>,
    /// Where the `use` is: a refusal in the parser is drawn there.
    pub at: At,
    /// The text the parser was read from, a refusal in it quoting its
    /// line: `None` where it was made a value and not read.
    pub text: Option<Arc<str>>,
}

/// A parser as it is written. The grammar's rules may say text,
/// [`Item::Text`], and name no `tokens` and no `terminal`.
///
/// Its [`uses`](Parser::uses) are the parsers its `use`s included, kept
/// as they were read for nothing but what a refusal in one is said by:
/// the union itself is the rules and tokens, under their prefixes.
#[derive(Clone, Debug)]
pub struct Parser {
    pub tokens: Tokens,
    pub grammar: Grammar,
    /// Each `use` in the order it stood, the parser it included and its
    /// text: a place of the description is its own where its source is
    /// 0, and of the `i`th of these where it is `i`.
    pub uses: Vec<Use>,
    /// The text it was read from, `None` where it was made a value: the
    /// text its own places are of, which a parser including it quotes.
    pub text: Option<Arc<str>>,
}

/// Equal by what it says, its tokens and its grammar: its `uses` and
/// its text are where it was said, as a part's [`At`] is, and no two
/// descriptions are unequal for them.
impl PartialEq for Parser {
    fn eq(&self, other: &Parser) -> bool {
        self.tokens == other.tokens && self.grammar == other.grammar
    }
}

impl Eq for Parser {}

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
        if more.grammar.nesting != crate::grammar::Nesting::Default {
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
        Ok(Parser { tokens, grammar, uses: self.uses.clone(), text: self.text.clone() })
    }

    /// `error` over this parser's own text: a place of a parser it
    /// included is at the `use` that included it, and each `use` the
    /// place's source names adds a note of its line there, so that
    /// whose text the place is of is not lost by the error's being
    /// drawn over this parser's.
    pub(crate) fn placed(&self, error: Error) -> Error {
        placed(&self.uses, error)
    }
}

/// The error with every place of the parsers `uses` included moved to
/// the `use` that included it, each with a note of its line there: an
/// error over the includer's own text.
fn placed(uses: &[Use], mut error: Error) -> Error {
    let mut notes = std::mem::take(&mut error.notes);
    let mut place = |pos: Pos| {
        let mut at = pos;
        while at.source != 0 {
            let Some(use_) = uses.get(at.source as usize - 1) else { break };
            let mut note = format!("in `{}`", use_.alias);
            if let Some(text) = &use_.text {
                note.push_str(": `");
                note.push_str(line(text, at.at));
                note.push('`');
            }
            notes.push(note);
            at = use_.at.into();
        }
        at
    };
    error.at = place(error.at);
    error.labels.iter_mut().for_each(|(pos, _)| *pos = place(*pos));
    error.notes = notes;
    error
}

/// The line `at` is of `text`, trimmed: what a note of a place inside a
/// parser another included quotes.
fn line(text: &str, at: u32) -> &str {
    let mut end = (at as usize).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let start = text[..end].rfind('\n').map_or(0, |at| at + 1);
    let end = text[start..].find('\n').map_or(text.len(), |at| start + at);
    text[start..end].trim()
}

/// An included parser's names as they are in the parser that includes
/// it, and its places.
struct Included<'a> {
    prefix: &'a str,
    /// The source id its parts take: one past the last of the parser
    /// including, the parser included itself, and its own `use`s the
    /// ids after that.
    source: u32,
    /// The included tokens by their own names: `Num` is `DNum` under
    /// `d`, or the including parser's token of the same text.
    tokens: HashMap<&'a str, String>,
    /// The mode its top level joins: `main`, or the mode named.
    main: &'a str,
}

impl Included<'_> {
    /// A place of the parser included, which the whole reports at the
    /// `use`: its byte as it was there, in the source of the parser.
    fn place(&self, pos: At) -> At {
        At { at: pos.at, source: self.source + pos.source }
    }

    /// A rule, a tier, a `let` or a mode: `stamp` is `d_stamp`.
    fn lower(&self, name: &str) -> String {
        format!("{}_{name}", self.prefix)
    }

    fn name(&self, name: &str) -> String {
        self.tokens.get(name).cloned().unwrap_or_else(|| self.lower(name))
    }

    fn named(&self, named: &Named) -> Named {
        Named { name: self.name(&named.name), pos: self.place(named.pos) }
    }

    fn mode(&self, mode: &str, pos: At) -> (String, At) {
        (if mode == "main" { self.main.to_string() } else { self.lower(mode) }, self.place(pos))
    }

    fn expr(&self, expr: &Expr) -> Expr {
        let all = |parts: &[Expr]| parts.iter().map(|part| self.expr(part)).collect();
        let one = |inner: &Expr| Box::new(self.expr(inner));
        let kind = match &expr.kind {
            ExprKind::Named(name) => ExprKind::Named(self.lower(name)),
            ExprKind::Concat(parts) => ExprKind::Concat(all(parts)),
            ExprKind::Alt(parts) => ExprKind::Alt(all(parts)),
            ExprKind::Diff(parts) => ExprKind::Diff(all(parts)),
            ExprKind::Star(inner) => ExprKind::Star(one(inner)),
            ExprKind::Plus(inner) => ExprKind::Plus(one(inner)),
            ExprKind::Opt(inner) => ExprKind::Opt(one(inner)),
            ExprKind::Times(inner, n) => ExprKind::Times(one(inner), *n),
            ExprKind::Range(inner, lo, hi) => ExprKind::Range(one(inner), *lo, *hi),
            leaf => leaf.clone(),
        };
        Expr { pos: self.place(expr.pos), kind }
    }

    fn token(&self, token: &Token) -> Token {
        let then = match &token.then {
            Then::Push(mode, pos) => {
                let (mode, pos) = self.mode(mode, *pos);
                Then::Push(mode, pos)
            }
            Then::Goto(mode, pos) => {
                let (mode, pos) = self.mode(mode, *pos);
                Then::Goto(mode, pos)
            }
            then => then.clone(),
        };
        Token { name: self.name(&token.name), pos: self.place(token.pos), expr: self.expr(&token.expr), then }
    }

    fn items(&self, items: &[Item]) -> Vec<Item> {
        items
            .iter()
            .map(|item| match item {
                Item::Ref(name, pos) => Item::Ref(self.name(name), self.place(*pos)),
                Item::Text(text, pos) => Item::Text(text.clone(), self.place(*pos)),
                Item::Opt(inner) => Item::Opt(self.items(inner)),
                Item::Rep { items, plus } => Item::Rep { items: self.items(items), plus: *plus },
                Item::Group(alts) => Item::Group(
                    alts.iter()
                        .map(|alt| Choice { items: self.items(&alt.items), label: alt.label.as_ref().map(|l| Named { name: l.name.clone(), pos: self.place(l.pos) }) })
                        .collect(),
                ),
                Item::Named(field, inner) => {
                    let mut inner = self.items(std::slice::from_ref(&**inner));
                    Item::Named(Named { name: field.name.clone(), pos: self.place(field.pos) }, Box::new(inner.pop().expect("one item is one")))
                }
                Item::Sep { item, sep, plus, trailing } => Item::Sep { item: self.items(item), sep: self.items(sep), plus: *plus, trailing: *trailing },
                Item::Char(c, at) => Item::Char(*c, self.place(*at)),
                Item::Action(action) => Item::Action(Named { name: action.name.clone(), pos: self.place(action.pos) }),
                Item::Tier(_) => item.clone(),
            })
            .collect()
    }

    fn alts(&self, alts: &[Alt]) -> Vec<Alt> {
        alts.iter().map(|alt| Alt { items: self.items(&alt.items), label: alt.label.clone(), pos: self.place(alt.pos) }).collect()
    }
}

/// Every name and every text the items say, sugar looked into.
fn said<'a>(items: &'a [Item], names: &mut Vec<&'a str>, texts: &mut Vec<&'a str>) {
    for item in items {
        match item {
            Item::Ref(name, _) => names.push(name),
            Item::Text(text, _) => texts.push(text),
            Item::Opt(inner) | Item::Rep { items: inner, .. } => said(inner, names, texts),
            Item::Group(alts) => alts.iter().for_each(|alt| said(&alt.items, names, texts)),
            Item::Named(_, inner) => said(std::slice::from_ref(&**inner), names, texts),
            Item::Sep { item, sep, .. } => {
                said(item, names, texts);
                said(sep, names, texts);
            }
            Item::Char(..) | Item::Tier(_) | Item::Action(..) => {}
        }
    }
}

fn said_by<'a>(rule: &'a crate::grammar::Rule, names: &mut Vec<&'a str>, texts: &mut Vec<&'a str>) {
    for alt in rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts) {
        said(&alt.items, names, texts);
    }
}

impl Parser {
    /// The parser with the rules of `inner` that its own rules name, a
    /// sub-language, and the tokens those say: `stamp` of `inner`
    /// included under `d` is the rule `d_stamp`, its token `Num` is
    /// `DNum`, a `let`, a tier or a mode `d_<name>`. A rule of `inner`
    /// no rule here reaches is left out, and so is a token only such a
    /// rule says; what `inner` ignores is ignored here.
    ///
    /// `inner`'s `ws`, `start`, `nesting` and what it asks a macro to
    /// emit are its own and are not included: its tokens join `mode`
    /// of this parser (`None`: the top level) and are parted by what
    /// that mode skips, which must be what parted them there. A token
    /// of `inner` that is one text this parser has a token of, at the
    /// top level, is that token; text a rule of either writes is one
    /// token, as [`split`] makes it.
    ///
    /// The whole is checked as any parser is, by what is made of it:
    /// nothing is refused here but a name said twice. `inner`'s parts
    /// keep their places, in its own source ([`Parser::uses`]), which
    /// a refusal is drawn over this parser's at `at`, with a note of
    /// its line there.
    pub fn include(&self, prefix: &str, at: At, inner: &Parser, mode: Option<&str>) -> Result<Parser, Error> {
        let (Tokens::Text(own), Tokens::Text(lexer)) = (&self.tokens, &inner.tokens) else {
            return Err(Error::new(at, "a parser over bytes is not included, and includes none"));
        };
        if lexer.keywords && !own.keywords {
            return Err(Error::new(at, format!("`{prefix}` says `keywords;`, which is of a whole lexer: say `keywords;` here too")));
        }
        // What skips between the tokens where these join, which must be
        // what parted them there: `inner`'s own `ws` is not included.
        let skips = match mode {
            None => Some(&own.ws),
            Some(named) => own.modes.iter().find(|own| own.name == named).and_then(|own| own.ws.as_ref()),
        };
        if skips != Some(&lexer.ws) {
            return Err(Error::new(
                at,
                format!("`{prefix}` skips other whitespace than this parser: enter it by a mode, `use … as {prefix} in mode;`"),
            ));
        }
        let camel: String = prefix
            .split('_')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let mut cs = p.chars();
                let mut out = String::new();
                if let Some(c) = cs.next() {
                    out.extend(c.to_uppercase());
                    out.push_str(cs.as_str());
                }
                out
            })
            .collect();
        // The source of the parser included: one past this parser's
        // own `use`s, its own sources the ones after it.
        let source = (self.uses.len() + 1) as u32;

        // The rules of `inner` the rules here reach, and what they say.
        let rules = &inner.grammar.rules;
        let by_name: HashMap<&str, usize> = rules
            .iter()
            .enumerate()
            .flat_map(|(i, rule)| {
                let tiers = rule.tiers.iter().filter_map(|tier| tier.name.as_ref()).map(move |name| (name.name.as_str(), i));
                tiers.chain([(rule.name.as_str(), i)])
            })
            .collect();
        let lead = format!("{prefix}_");
        let (mut names, mut texts) = (Vec::new(), Vec::new());
        self.grammar.rules.iter().for_each(|rule| said_by(rule, &mut names, &mut texts));
        let mut reached = vec![false; rules.len()];
        let mut todo: Vec<usize> = names.iter().filter_map(|name| by_name.get(name.strip_prefix(&lead)?).copied()).collect();
        if todo.is_empty() {
            return Err(Error::new(at, format!("no rule here names a rule of `{prefix}`: one is said as `{lead}<rule>`")));
        }
        let (mut names, mut texts) = (Vec::new(), Vec::new());
        while let Some(rule) = todo.pop() {
            if std::mem::replace(&mut reached[rule], true) {
                continue;
            }
            let from = names.len();
            said_by(&rules[rule], &mut names, &mut texts);
            todo.extend(names[from..].iter().filter_map(|name| by_name.get(name).copied()));
        }
        let said: HashSet<&str> = names.into_iter().chain(inner.grammar.ignores.iter().map(|token| token.name.as_str())).collect();

        // The tokens: those the reached rules say, what is ignored, and
        // what enters a mode; every mode, where there is one.
        let kept: Vec<&Token> = lexer.tokens.iter().filter(|token| said.contains(token.name.as_str()) || token.then != Then::Stay).collect();
        let mut cx = Included { prefix, source, tokens: HashMap::new(), main: mode.unwrap_or("main") };
        let mut unmergeable: HashSet<&str> = HashSet::new();
        for token in lexer.modes.iter().flat_map(|m| &m.tokens) {
            unmergeable.insert(token.name.as_str());
        }
        for token in &kept {
            if token.then != Then::Stay {
                unmergeable.insert(token.name.as_str());
            }
        }
        let mut shared: HashSet<&str> = HashSet::new();
        for token in kept.iter().copied().chain(lexer.modes.iter().flat_map(|mode| &mode.tokens)) {
            let one_text = matches!(token.expr.kind, ExprKind::Sym(_) | ExprKind::Str(_))
                && token.then == Then::Stay
                && !unmergeable.contains(token.name.as_str());
            // One text is one token: this parser's, where it has it.
            let same = own.tokens.iter().find(|has| mode.is_none() && one_text && has.then == Then::Stay && has.expr.kind == token.expr.kind);
            if same.is_some() {
                shared.insert(&token.name);
            }
            cx.tokens.insert(&token.name, same.map_or_else(|| format!("{camel}{}", token.name), |same| same.name.clone()));
        }
        let mut tokens: Vec<Token> = kept.iter().filter(|token| !shared.contains(token.name.as_str())).map(|token| cx.token(token)).collect();
        // In a mode, text a rule writes is a token of the mode: `split`
        // makes a token for text at the top level alone.
        if mode.is_some() {
            let declared: HashSet<String> = lexer.tokens.iter().filter_map(|token| match &token.expr.kind {
                ExprKind::Sym(c) => Some(c.to_string()),
                ExprKind::Str(s) | ExprKind::Fold(s) => Some(s.clone()),
                _ => None,
            }).collect();
            let mut made: HashSet<&str> = HashSet::new();
            let mut used_names: HashSet<String> = tokens.iter().map(|t| t.name.clone()).collect();
            used_names.extend(own.tokens.iter().map(|t| t.name.clone()));
            for text in texts {
                if !declared.contains(text) && made.insert(text) {
                    let raw: String = text.chars().map(punct_name).collect();
                    let raw = match raw.chars().next() {
                        None => "Lit".to_string(),
                        Some(digit) if digit.is_ascii_digit() && camel.is_empty() => format!("N{raw}"),
                        Some(_) => raw,
                    };
                    let base = format!("{camel}{raw}");
                    let name = (0..)
                        .map(|i| if i == 0 { base.clone() } else { format!("{base}{i}") })
                        .find(|n| !used_names.contains(n))
                        .expect("some number is free");
                    used_names.insert(name.clone());
                    let pos = cx.place(lexer.pos);
                    tokens.push(Token { name, pos, expr: Expr { pos, kind: ExprKind::Str(text.to_string()) }, then: Then::Stay });
                }
            }
        }
        let mut modes: Vec<Mode> = lexer
            .modes
            .iter()
            .map(|mode| Mode {
                name: cx.lower(&mode.name),
                pos: cx.place(mode.pos),
                ws: mode.ws.as_ref().map(|ws| cx.expr(ws)),
                tokens: mode.tokens.iter().map(|token| cx.token(token)).collect(),
            })
            .collect();
        if let Some(mode) = mode {
            modes.insert(0, Mode { name: mode.to_string(), pos: at, ws: None, tokens: std::mem::take(&mut tokens) });
        }
        let lets = lexer.lets.iter().map(|named| Let { name: cx.lower(&named.name), pos: cx.place(named.pos), expr: cx.expr(&named.expr) }).collect();
        let comments = lexer.comments.iter().map(|comment| Comment { pos: cx.place(comment.pos), ..comment.clone() }).collect();

        let mut grammar = Grammar {
            name: prefix.to_string(),
            pos: at,
            tokens: None,
            start: None,
            labels: inner.grammar.labels.clone(),
            token_labels: Vec::new(),
            terminals: Vec::new(),
            ignores: inner.grammar.ignores.iter().map(|token| cx.named(token)).collect(),
            nesting: crate::grammar::Nesting::Default,
            no_ast: None,
            rules: Vec::new(),
            skips: Vec::new(),
            chooses: Vec::new(),
            tables: false,
            ast: None,
            ast_spans: false,
            semantics: None,
            output: None,
            silents: Vec::new(),
            steps: None,
            reader: None,
            lang: None,
        };
        for (token, words) in &inner.grammar.token_labels {
            // A rule's words, or a token's: this parser's own of a token it shares.
            if !shared.contains(token.as_str()) && (cx.tokens.contains_key(token.as_str()) || by_name.get(token.as_str()).is_some_and(|rule| reached[*rule])) {
                grammar.token_labels.push((cx.name(token), words.clone()));
            }
        }
        for rule in rules.iter().enumerate().filter(|(i, _)| reached[*i]).map(|(_, rule)| rule) {
            let name = cx.lower(&rule.name);
            if self.grammar.rules.iter().any(|has| has.name == name) {
                return Err(Error::new(at, format!("`{name}` is a rule of the parser already, and the name `{}` of `{prefix}` has under it", rule.name)));
            }
            let tiers = rule.tiers.iter().map(|tier| crate::grammar::Tier { assoc: tier.assoc, name: tier.name.as_ref().map(|name| cx.named(name)), alts: cx.alts(&tier.alts) });
            grammar.rules.push(crate::grammar::Rule { name, pos: cx.place(rule.pos), tiers: tiers.collect(), alts: cx.alts(&rule.alts) });
        }
        // The `use`s of the whole: this parser's own, this one, and the
        // parser included's, their places in its source — the mode one
        // of its own named renamed as its tokens are, so a rule of what
        // it included resolves its text to a token of that mode.
        let mut uses = self.uses.clone();
        uses.push(Use { alias: prefix.to_string(), mode: mode.map(str::to_string), at, text: inner.text.clone() });
        for mut use_ in inner.uses.iter().cloned() {
            use_.at = At { at: use_.at.at, source: source + use_.at.source };
            use_.mode = use_.mode.as_ref().map(|mode| cx.mode(mode, use_.at).0);
            uses.push(use_);
        }
        let whole = self.extended(&Extension { pos: at, lets, tokens, modes, keywords: false, comments, grammar });
        match whole {
            Ok(mut whole) => {
                whole.uses = uses;
                Ok(whole)
            }
            Err(error) => Err(placed(&uses, error)),
        }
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
    /// The first token declared as each text in each mode: a rule whose
    /// place is of a `use` that named one writes text that resolves to
    /// a token of the mode, and not the top level's of the same text.
    in_mode: HashMap<&'a str, HashMap<&'a str, &'a str>>,
    /// The mode each `use` included in, by the source id of the places
    /// of what it included: `None` where it named none.
    sources: Vec<Option<&'a str>>,
    taken: HashSet<&'a str>,
    /// `lits` by token name, the made ones by text too, and the
    /// characters given: a grammar of many pieces of text looked in once
    /// each, and not along all made before it.
    named: HashMap<String, usize>,
    made: HashMap<String, usize>,
    chars: HashSet<char>,
}

impl<'a> Rewrite<'a> {
    fn new(
        declared: &'a [(String, String, At)],
        taken: &'a [String],
        sources: Vec<Option<&'a str>>,
        per_mode: &'a [(String, String, String)],
    ) -> Self {
        let mut by_name = HashMap::new();
        let mut by_text = HashMap::new();
        for (name, text, at) in declared {
            by_name.entry(name.as_str()).or_insert((text.as_str(), *at));
            by_text.entry(text.as_str()).or_insert(name.as_str());
        }
        let mut in_mode: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
        for (mode, text, token) in per_mode {
            in_mode.entry(mode.as_str()).or_default().entry(text.as_str()).or_insert(token.as_str());
        }
        Rewrite {
            lits: Vec::new(),
            declared: by_name,
            declared_as: by_text,
            in_mode,
            sources,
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
                Item::Text(..) | Item::Char(..) | Item::Tier(_) | Item::Action(..) => item.clone(),
            });
        }
        out
    }

    /// The exact terminal for `text`. Said by a token's name it is that
    /// token's; said as text it is the first token declared as that
    /// text — of the mode of the `use` that included the parser whose
    /// rule writes it, where one was named, the top level's otherwise.
    fn terminal(&mut self, text: &str, pos: At, named: Option<&String>) -> Item {
        let declared = named.cloned().or_else(|| self.token_of(text, pos));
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
                    // The private use area, starting at `0xE000 + self.lits.len()`
                    // and skipping any code point already taken so a literal PUA
                    // char can never collide with a synthetic one.
                    _ => {
                        let mut code = 0xE000u32 + self.lits.len() as u32;
                        loop {
                            if code > 0xF8FF && code < 0xF_0000 {
                                code = 0xF_0000;
                            }
                            let cand = char::from_u32(code).expect("in the private use area");
                            if !self.chars.contains(&cand) {
                                break cand;
                            }
                            code += 1;
                        }
                    }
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
        Item::Char(self.lits[at].ch, pos)
    }

    /// The token a rule's text resolves to, `pos` saying whose text it
    /// is: of the mode of the `use` that included the parser the rule
    /// is of, where the `use` named one — one text two tokens then, the
    /// top level's and the mode's, each rule's its own side's — and
    /// otherwise the first token declared as the text, the top level's
    /// before each mode's.
    fn token_of(&self, text: &str, pos: At) -> Option<String> {
        let of_mode = pos
            .source
            .checked_sub(1)
            .and_then(|source| self.sources.get(source as usize))
            .and_then(|mode| *mode)
            .and_then(|mode| self.in_mode.get(mode)?.get(text).copied());
        of_mode.or_else(|| self.declared_as.get(text).map(|token| *token)).map(str::to_string)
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
            let mut seen_decl = HashSet::new();
            let declared = lexer
                .tokens
                .iter()
                .chain(modes)
                .filter_map(literal)
                .filter(|(name, _, _)| seen_decl.insert(name.clone()))
                .collect();
            let made = Comment::tokens(&lexer.comments).into_iter().map(|(name, _)| name);
            let taken = lexer
                .tokens
                .iter()
                .chain(lexer.modes.iter().flat_map(|mode| &mode.tokens))
                .map(|token| token.name.clone())
                .chain(made)
                .collect();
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

    // The mode each `use` included in, and the first token each mode
    // declares as one piece of text: a rule of a parser a `use` included
    // in a mode writes text that resolves to a token of the mode, and
    // not the top level's of the same text.
    let sources: Vec<Option<&str>> = parser.uses.iter().map(|use_| use_.mode.as_deref()).collect();
    let per_mode: Vec<(String, String, String)> = match &parser.tokens {
        Tokens::Text(lexer) => lexer
            .modes
            .iter()
            .flat_map(|mode| mode.tokens.iter().filter_map(literal).map(|(token, text, _)| (mode.name.clone(), text, token)))
            .collect(),
        Tokens::Bytes(_) => Vec::new(),
    };

    // The rules, with each piece of text and each name of a declared one
    // turned into the exact terminal it stands for.
    let mut cx = Rewrite::new(&declared, &taken, sources, &per_mode);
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
    for (ch, words) in &source.labels {
        if let Some((_, existing)) = labels.iter().find(|(c, _)| c == ch) {
            if existing != words {
                return Err(Error::new(source.pos, format!("terminal `{ch}` has conflicting labels: `{existing}` and `{words}`")));
            }
            continue;
        }
        labels.push((*ch, words.clone()));
    }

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
    if moded && let Some(at) = source.reader {
        return Err(Error::new(at, "`reader;` is not supported on a parser with modes"));
    }
    let emit_ast = source.no_ast.is_none();
    let nesting = match source.nesting {
        crate::grammar::Nesting::Default if matches!(parser.tokens, Tokens::Text(_)) => {
            crate::grammar::Nesting::Limit(crate::grammar::DEFAULT_NESTING)
        }
        other => other,
    };
    let grammar = Grammar {
        name: GRAMMAR.to_string(),
        tokens: Some(Named { name: "token".to_string(), pos: source.pos }),
        ast: emit_ast.then_some(source.pos),
        ast_spans: emit_ast,
        no_ast: source.no_ast,
        nesting,
        // A reader goes by the lexer's kinds, which a grammar is tied
        // to by its tokens: it has one where none of them is a literal.
        reader: (!moded).then_some(source.pos),
        terminals: lits.iter().map(|l| Terminal { exact: l.ch, token: l.token.clone() }).collect(),
        labels,
        token_labels: source.token_labels.iter().filter(|(token, _)| !is_lit(token)).cloned().collect(),
        rules,
        ignores,
        ..(*source).clone()
    };
    let spelling = lits.iter().map(|l| (l.ch, shown(&l.text))).collect();
    Ok(Split { tokens, grammar, spelling })
}
