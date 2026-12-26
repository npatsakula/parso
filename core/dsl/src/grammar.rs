//! A grammar: rules over a lexer's tokens, their operators in tiers.

use crate::{Error, At};
use parso_core::cfg::{Checked, Sym};
use parso_core::lr::{ExpectedTerm, Lr, Refusal, Term};
use parso_core::nu::Certificate;
use std::collections::BTreeSet;

/// One element of a production, sugar and all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// A character of a rule, which a `terminal` declares a token of:
    /// where it stands, which is where a refusal of it stands.
    Char(char, At),
    /// A rule or a token, by its name.
    Ref(String, At),
    /// Text a rule of a parser says as itself, `"+"`, `"true"`: only a
    /// parser's grammar has these, and [`split`](crate::parser::split)
    /// makes a terminal of each.
    Text(String, At),
    /// `[ … ]`, `x?`, `( … )?` — optional.
    Opt(Vec<Item>),
    /// `( … )*` / `( … )+`, `x*` / `x+`.
    Rep { items: Vec<Item>, plus: bool },
    /// `( a | b )` — wraps in a fresh nonterminal; `( a = "x" | b = "y" )`
    /// names its alternatives as a rule's productions are named.
    Group(Vec<Choice>),
    /// `@name` — a semantic action after the symbols before it. Its
    /// synthetic production consumes that prefix and its value replaces
    /// it in the enclosing production.
    Action(Named),
    /// `name:item` — a symbol of a production with a name, which makes
    /// the production a struct in the typed tree: a field of that name.
    Named(Named, Box<Item>),
    /// `sep(x, ',')` / `sep1(x, ',')` — items with a separator between
    /// them and none after the last; `plus` needs at least one item.
    /// `sep_trailing`, `sep1_trailing`: one after the last if it likes.
    Sep { item: Vec<Item>, sep: Vec<Item>, plus: bool, trailing: bool },
    /// A tier of a rule that has them, by its nonterminal's name: what a
    /// production's own rule becomes at its ends, and a tier's name
    /// wherever it is said. Only a lowered grammar has these.
    Tier(String),
}

/// The label of the production that takes a tier to the next one. No
/// rule can write it.
pub const NEXT_TIER: &str = "$next";

/// The label of the synthetic production a positioned action lowers to.
/// No rule can write it.
pub const ACTION: &str = "$action";

/// How the operators of a tier group: `a - b - c` from the left, `a -> b
/// -> c` from the right, `a == b == c` not at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assoc {
    Left,
    Right,
    None,
}

impl Assoc {
    /// The word a tier is said with.
    pub fn word(self) -> &'static str {
        match self {
            Assoc::Left => "left",
            Assoc::Right => "right",
            Assoc::None => "none",
        }
    }
}

/// `items = "label"`, or `items` alone where it is its rule's only
/// production: the label is then empty, and the rule's type in a tree a
/// struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alt {
    pub items: Vec<Item>,
    pub label: String,
    /// Where the label stands.
    pub pos: At,
}

/// One alternative of a group: its items, and the label it may have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub items: Vec<Item>,
    pub label: Option<Named>,
}

impl Choice {
    pub fn new(items: Vec<Item>) -> Choice {
        Choice { items, label: None }
    }
}

impl Item {
    /// The item a name is on, or the item itself.
    pub fn unnamed(&self) -> &Item {
        match self {
            Item::Named(_, inner) => inner,
            other => other,
        }
    }
}

/// `left { … }`, `right name { … }`, `none { … }`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tier {
    pub assoc: Assoc,
    pub name: Option<Named>,
    pub alts: Vec<Alt>,
}

/// `rule name { tiers, loosest first; then the productions in none }`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub name: String,
    pub pos: At,
    pub tiers: Vec<Tier>,
    pub alts: Vec<Alt>,
}

/// A name, and where it is said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub pos: At,
}

/// `terminal '+' = Plus;`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub exact: char,
    pub token: Named,
}

/// The default nesting limit for text `parser!` when neither `nesting N;` nor
/// `nesting unlimited;` is written. Byte `parser!` formats use their runtime
/// `CountedEngine` / `Limits::depth` limit (also defaulting to 512).
pub const DEFAULT_NESTING: u32 = 512;

/// How deep a grammar's tree may nest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Nesting {
    /// Not written: text `parser!` resolves this to [`DEFAULT_NESTING`], while
    /// byte `parser!` (whose runtime engine enforces `Limits::depth`, default
    /// 512) and standalone `grammar!` leave compile-time nesting unset.
    #[default]
    Default,
    /// `nesting N;`: refuse trees nested deeper than `N`.
    Limit(u32),
    /// `nesting unlimited;`: explicitly opt out of the default limit.
    Unlimited,
}

impl Nesting {
    /// Resolves to an optional numeric limit, using `default` when
    /// [`Nesting::Default`].
    pub fn limit(self, default: Option<u32>) -> Option<u32> {
        match self {
            Nesting::Default => default,
            Nesting::Limit(n) => Some(n),
            Nesting::Unlimited => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grammar {
    pub name: String,
    pub pos: At,
    /// `tokens path;`: the lexer's module, as written, and where.
    pub tokens: Option<Named>,
    pub start: Option<Named>,
    /// `label '+' = "plus";`
    pub labels: Vec<(char, String)>,
    /// `label Number = "a number";`
    pub token_labels: Vec<(String, String)>,
    pub terminals: Vec<Terminal>,
    /// `ignore Token, Token;`: tokens the lexer makes and no rule sees.
    pub ignores: Vec<Named>,
    /// `nesting N;` or `nesting unlimited;`: how deep the tree may be.
    pub nesting: Nesting,
    pub rules: Vec<Rule>,
    /// What the macros are asked to emit, which changes nothing of the
    /// language: `skip rule;`, `choose rule, rule;`, `tables;`, `ast;`,
    /// `semantics;`, `steps;`, `reader;`.
    /// `ast`, `semantics`, `steps` and `reader` are where each is said.
    pub skips: Vec<Named>,
    pub chooses: Vec<Named>,
    pub tables: bool,
    pub ast: Option<At>,
    /// `ast spans;`: each node of the tree with where it stood, as a
    /// parser's always has.
    pub ast_spans: bool,
    /// `no_ast;`: opt out of emitting the typed `ast` module in `parser!`.
    pub no_ast: Option<At>,
    /// `semantics;`: the grammar gets a `Semantics` trait, a type per
    /// rule, inline group and positioned action, and a fallible method
    /// per production or action, for a user's own actions — where it is said.
    pub semantics: Option<At>,
    /// `output name, name;`: the semantic methods a session stops after,
    /// by the action's or the production's name — where it is said. With
    /// none, a session stops after every positioned action; with one, the
    /// other actions are the parse's own, run where they reduce with no
    /// stop, and the walk between two stops is a descent through the
    /// productions with what it collects in locals.
    pub output: Option<(At, Vec<Named>)>,
    /// `silent name, name;`: structural rules omitted from `Semantics`
    /// (no associated type or trait methods, no nesting bump), allowing
    /// O(1) tail-call elimination in `WalkIr`.
    pub silents: Vec<Named>,
    pub steps: Option<At>,
    pub reader: Option<At>,
    /// `lang;`: the parser's language as a `pub const LANG` — where it
    /// is said. A `parser!`'s alone: a `grammar!`'s tokens are
    /// another's, whose languages it does not have.
    pub lang: Option<At>,
}

/// A lowering row: `(node, nt, prod, symbols)` with symbols over the
/// core `Sym` vocabulary.
pub type Row = (String, String, Option<String>, Vec<Sym<char, String, String>>);

/// The productions of a rule or of a tier, each with its label.
pub type Alts = Vec<(Vec<Item>, String)>;

/// A grammar as the engine is built from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered {
    pub name: String,
    pub pos: At,
    pub start: String,
    /// The rules, a rule with tiers being its first.
    pub rules: Vec<(String, At, Alts)>,
    /// The tiers of rules that have them, the first aside, which is the
    /// rule: `(nonterminal, rule, productions)`.
    pub tiers: Vec<(String, String, Alts)>,
    pub rows: Vec<Row>,
    /// Every token a rule names, each time it does.
    pub token_refs: Vec<String>,
    /// Whether the grammar is held to its lexer's kinds: it declares a
    /// terminal, or asks for a reader over a lexer.
    pub strict_bridge: bool,
    /// The names of the symbols of each production that names them.
    pub fields: Fields,
    /// Where each production is written, by its label: what a refusal
    /// points at.
    pub places: Vec<Place>,
    /// What each nonterminal the sugar makes is as it is written.
    pub sugar: Vec<Sugar>,
}

/// A production of a rule or of a tier, by its nonterminal and label,
/// and where its label is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub nt: String,
    pub label: String,
    pub pos: At,
}

/// A nonterminal of `x?`, `x*`, `x+`, a group or `sep`: the item as it
/// is written, the production it is written in, by nonterminal and
/// label, the rule, and what of the item it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sugar {
    pub nt: String,
    pub item: Item,
    pub owner: (String, String),
    pub rule: String,
    pub made: Made,
}

/// What a nonterminal of a lowered grammar is: a rule, a tier of one
/// past its first, or what the lowering made of an item of one. Its name
/// says the same, `rule$grp3`, for the eye and for the emitted names;
/// what it is is read here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Made {
    Rule,
    Tier,
    /// `x?`, `[x]`: `empty`, `some`.
    Opt,
    /// `x*`, `x+`: `empty` or `one`, `more`.
    Rep,
    /// `sep(x, s)`: `empty`, `some: x tail`.
    Sep,
    /// What follows a `sep`'s first item: `empty`, `more: s x tail`.
    Tail,
    /// `sep_trailing(x, s)`: `empty` or `last: x s`, `one: x`, `more: x s self`.
    Trail,
    /// `@name`: one synthetic production for the completed prefix before
    /// the action, whose value is the action's associated type.
    Action,
    /// `( a | b )`, a production an alternative; its number among the
    /// rule's made nonterminals.
    Group(usize),
}

impl Lowered {
    /// What the nonterminal `nt` is, and the rule it is of.
    pub fn origin<'a>(&'a self, nt: &'a str) -> (&'a str, Made) {
        if let Some(sugar) = self.sugar.iter().find(|sugar| sugar.nt == nt) {
            return (&sugar.rule, sugar.made);
        }
        match self.tiers.iter().find(|(tier, _, _)| tier == nt) {
            Some((_, rule, _)) => (rule, Made::Tier),
            None => (nt, Made::Rule),
        }
    }
}

/// Every name in `items` that is a tier's, as that tier.
fn name_tiers(items: &mut [Item], named: &[(String, String)]) {
    for item in items {
        match item {
            Item::Ref(id, _) => {
                if let Some((_, nt)) = named.iter().find(|(name, _)| id == name) {
                    *item = Item::Tier(nt.clone());
                }
            }
            Item::Char(..) | Item::Tier(_) | Item::Text(..) | Item::Action(..) => {}
            Item::Opt(inner) | Item::Rep { items: inner, .. } => name_tiers(inner, named),
            Item::Group(alts) => alts.iter_mut().for_each(|alt| name_tiers(&mut alt.items, named)),
            Item::Sep { item, sep, .. } => {
                name_tiers(item, named);
                name_tiers(sep, named);
            }
            Item::Named(_, inner) => name_tiers(std::slice::from_mut(&mut **inner), named),
        }
    }
}

/// The names a production's own symbols have, one a symbol; empty where
/// none has one.
fn names_of(items: &[Item]) -> Vec<Option<String>> {
    if !items.iter().any(|item| matches!(item, Item::Named(..))) {
        return Vec::new();
    }
    let mut names = Vec::new();
    for item in items {
        if matches!(item, Item::Action(..)) {
            continue;
        }
        names.push(match item {
            Item::Named(name, _) => Some(name.name.clone()),
            _ => None,
        });
    }
    names
}

/// A label is a variant of the typed vocabulary: with `$` read as `_`,
/// an identifier that a raw one can stand for, or empty (a rule's only
/// production, or a group's unnamed alternative).
fn check_label(label: &str, pos: At) -> Result<(), Error> {
    if matches!(label, NEXT_TIER | ACTION) {
        return Err(Error::new(pos, format!("`{label}` is reserved for a production the grammar makes")));
    }
    let name = label.strip_prefix("r#").unwrap_or(label).replace('$', "_");
    let mut chars = name.chars();
    let ident = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if label.is_empty() || ident && !matches!(name.as_str(), "_" | "self" | "Self" | "super" | "crate") {
        return Ok(());
    }
    Err(Error::new(pos, "a label names a variant: a letter or `_`, then letters, digits and `_`"))
}

/// Names stand on a production's own symbols and a group's alternatives',
/// once each. Actions may also stand inside `?`, `*`, `+`, and a `sep`
/// list's item, though never inside a `sep` separator (which carries no
/// value).
fn check_names(items: &[Item], allow_names: bool, allow_actions: bool, actions: &mut Vec<String>) -> Result<(), Error> {
    let mut seen: Vec<&str> = Vec::new();
    for item in items {
        match item {
            Item::Action(action) => {
                if !allow_actions {
                    return Err(Error::new(
                        action.pos,
                        "an action cannot stand in a `sep` separator, which carries no value; place it in the item instead",
                    ));
                }
                check_label(&action.name, action.pos)?;
                if actions.iter().any(|a| a == &action.name) {
                    return Err(Error::new(action.pos, format!("`@{}` names two actions of one production", action.name)));
                }
                actions.push(action.name.clone());
            }
            Item::Named(name, inner) => {
                if let Item::Action(action) = &**inner {
                    return Err(Error::new(name.pos, format!("an action is already named by `@{}` and cannot be a field", action.name)));
                }
                if !allow_names {
                    return Err(Error::new(
                        name.pos,
                        format!("`{}` names a part of a list or an option: name the whole of it, `{}:[ … ]`, `{}:( … )*`", name.name, name.name, name.name),
                    ));
                }
                if seen.contains(&name.name.as_str()) {
                    return Err(Error::new(name.pos, format!("`{}` names two symbols of one production", name.name)));
                }
                seen.push(&name.name);
                if let Item::Named(again, _) = &**inner {
                    return Err(Error::new(again.pos, "a symbol has one name"));
                }
                check_names(std::slice::from_ref(&**inner), false, allow_actions, actions)?;
            }
            Item::Char(..) | Item::Ref(..) | Item::Text(..) | Item::Tier(_) => {}
            Item::Opt(inner) | Item::Rep { items: inner, .. } => check_names(inner, false, allow_actions, actions)?,
            Item::Sep { item, sep, .. } => {
                check_names(item, false, allow_actions, actions)?;
                check_names(sep, false, false, actions)?;
            }
            Item::Group(alts) => {
                let mut labels: Vec<String> = Vec::with_capacity(alts.len());
                for (i, alt) in alts.iter().enumerate() {
                    let resolved = if let Some(label) = &alt.label {
                        if label.name.is_empty() {
                            return Err(Error::new(label.pos, "a group alternative label cannot be empty"));
                        }
                        check_label(&label.name, label.pos)?;
                        label.name.clone()
                    } else {
                        format!("alt{i}")
                    };
                    if labels.iter().any(|l| l == &resolved) {
                        let fallback = labels
                            .iter()
                            .enumerate()
                            .find(|(_, l)| *l == &resolved)
                            .and_then(|(prev, _)| alts[prev].label.as_ref().map(|l| l.pos))
                            .unwrap_or(At { at: 0, source: 0 });
                        let at = alt.label.as_ref().map_or(fallback, |l| l.pos);
                        return Err(Error::new(at, format!("two alternatives of a group are `{resolved}`")));
                    }
                    labels.push(resolved);
                    check_names(&alt.items, allow_names, allow_actions, &mut Vec::new())?;
                }
            }
        }
    }
    Ok(())
}

/// What a production's symbols are named, by its nonterminal and label:
/// `(nonterminal, production, a name or none a symbol)`, for the
/// productions that name any.
pub type Fields = Vec<(String, String, Vec<Option<String>>)>;

/// What the lowering of a grammar's productions gathers: the rows, the
/// nonterminals the sugar makes, the tokens named, the symbols' names,
/// and the count the made nonterminals are numbered by.
struct Lowering<'a> {
    rule_names: &'a BTreeSet<String>,
    rows: Vec<Row>,
    sugar: Vec<Sugar>,
    token_refs: Vec<String>,
    counter: usize,
    fields: Fields,
}

impl Lowering<'_> {
    fn fresh(&mut self) -> usize {
        self.counter += 1;
        self.counter
    }

    /// A row of a nonterminal: its production and symbols.
    fn row(&mut self, nt: &str, prod: &str, syms: Vec<Sym<char, String, String>>) {
        self.rows.push((nt.to_string(), nt.to_string(), Some(prod.to_string()), syms));
    }

    /// Lowers one sequence of `rule`, written in the production `owner`,
    /// its sugar made rows.
    fn seq(&mut self, items: &[Item], rule: &str, owner: &(String, String)) -> Vec<Sym<char, String, String>> {
        let made = |nt: &String, item: &Item, kind: Made, sugar: &mut Vec<Sugar>| {
            sugar.push(Sugar { nt: nt.clone(), item: item.clone(), owner: owner.clone(), rule: rule.to_string(), made: kind })
        };
        let mut syms = Vec::new();
        for item in items {
            match item {
                Item::Action(_) => {
                    let nt = format!("{rule}$act{}", self.fresh());
                    self.row(&nt, ACTION, syms.clone());
                    made(&nt, item, Made::Action, &mut self.sugar);
                    syms = vec![Sym::NonTerm(nt)];
                }
                Item::Named(_, inner) => {
                    syms.extend(self.seq(std::slice::from_ref(&**inner), rule, owner));
                }
                Item::Char(c, _) => syms.push(Sym::Exact(*c)),
                Item::Tier(nt) => syms.push(Sym::NonTerm(nt.clone())),
                Item::Text(text, _) => unreachable!("{text:?} in a grammar: `lower` refuses it"),
                Item::Ref(name, _) => {
                    if self.rule_names.contains(name) {
                        syms.push(Sym::NonTerm(name.clone()));
                    } else {
                        self.token_refs.push(name.clone());
                        syms.push(Sym::Payload(name.clone()));
                    }
                }
                Item::Opt(inner) => {
                    let nt = format!("{rule}$opt{}", self.fresh());
                    made(&nt, item, Made::Opt, &mut self.sugar);
                    let body = self.seq(inner, rule, owner);
                    self.row(&nt, "empty", vec![]);
                    self.row(&nt, "some", body);
                    syms.push(Sym::NonTerm(nt));
                }
                Item::Rep { items: inner, plus } => {
                    let nt = format!("{rule}$rep{}", self.fresh());
                    made(&nt, item, Made::Rep, &mut self.sugar);
                    let body = self.seq(inner, rule, owner);
                    let mut more = body.clone();
                    more.push(Sym::NonTerm(nt.clone()));
                    if *plus {
                        self.row(&nt, "one", body);
                    } else {
                        self.row(&nt, "empty", vec![]);
                    }
                    self.row(&nt, "more", more);
                    syms.push(Sym::NonTerm(nt));
                }
                Item::Sep { item, sep, plus, trailing: true } => {
                    // `x`, `x s` or `x s self`, right to left: after a
                    // separator an item or the list's end, which one token
                    // tells apart. `sep_trailing` may be nothing and has no
                    // `x s`, which `x s self` with nothing after is.
                    let nt = format!("{rule}$trail{}", self.fresh());
                    made(&nt, &Item::Sep { item: item.clone(), sep: sep.clone(), plus: *plus, trailing: true }, Made::Trail, &mut self.sugar);
                    let body = self.seq(item, rule, owner);
                    let between = self.seq(sep, rule, owner);
                    let mut last = body.clone();
                    last.extend(between);
                    let mut more = last.clone();
                    more.push(Sym::NonTerm(nt.clone()));
                    match plus {
                        true => self.row(&nt, "last", last),
                        false => self.row(&nt, "empty", vec![]),
                    }
                    self.row(&nt, "one", body);
                    self.row(&nt, "more", more);
                    syms.push(Sym::NonTerm(nt));
                }
                Item::Sep { item, sep, plus, trailing: false } => {
                    // `x (s x)*` behind one nonterminal, the tail behind
                    // another: after a separator an item has to follow, so
                    // no trailing separator, and one token of lookahead
                    // tells every production apart.
                    let n = self.fresh();
                    let nt = format!("{rule}$sep{n}");
                    let tail = format!("{rule}$tail{n}");
                    let whole = Item::Sep { item: item.clone(), sep: sep.clone(), plus: *plus, trailing: false };
                    made(&nt, &whole, Made::Sep, &mut self.sugar);
                    made(&tail, &whole, Made::Tail, &mut self.sugar);
                    let body = self.seq(item, rule, owner);
                    let between = self.seq(sep, rule, owner);
                    let mut more = between;
                    more.extend(body.iter().cloned());
                    more.push(Sym::NonTerm(tail.clone()));
                    self.row(&tail, "empty", vec![]);
                    self.row(&tail, "more", more);
                    let mut some = body;
                    some.push(Sym::NonTerm(tail));
                    if !*plus {
                        self.row(&nt, "empty", vec![]);
                    }
                    self.row(&nt, "some", some);
                    syms.push(Sym::NonTerm(nt));
                }
                Item::Group(alts) => {
                    // A group wraps in a fresh nonterminal with one
                    // `alt{i}` production per alternative: the core model
                    // keys productions by (node, prod), so two symbol
                    // sequences cannot share the enclosing rule's prod
                    // name.
                    let n = self.fresh();
                    let nt = format!("{rule}$grp{n}");
                    made(&nt, item, Made::Group(n), &mut self.sugar);
                    for (i, alt) in alts.iter().enumerate() {
                        let body = self.seq(&alt.items, rule, owner);
                        let label = alt.label.as_ref().map_or_else(|| format!("alt{i}"), |label| label.name.clone());
                        let names = names_of(&alt.items);
                        if !names.is_empty() {
                            self.fields.push((nt.clone(), label.clone(), names));
                        }
                        self.row(&nt, &label, body);
                    }
                    syms.push(Sym::NonTerm(nt));
                }
            }
        }
        syms
    }
}

impl Grammar {
    /// What an error calls a terminal by: the words its `label` says
    /// where the grammar declares one, else the terminal itself in
    /// quotes; a token by its `label`'s words, else its name; the end
    /// of input as such. The one wording of a terminal, read of the
    /// grammar's own word tables — what the macros' compile-time
    /// report, the handle, the report and the refusal each said their
    /// own way before. `Pn` is the name's type, borrowed (`&str`) or
    /// owned (`String`), as the caller's tables hold it.
    pub fn said<Pn: AsRef<str>>(&self, term: &ExpectedTerm<char, Pn>) -> String {
        match term {
            ExpectedTerm::Term(Term::Exact(c)) => self
                .labels
                .iter()
                .find(|(exact, _)| exact == c)
                .map_or_else(|| format!("'{c}'"), |(_, text)| text.clone()),
            ExpectedTerm::Term(Term::Payload(p)) => {
                let name: &str = p.as_ref();
                self.token_labels
                    .iter()
                    .find(|(token, _)| token == name)
                    .map_or_else(|| name.to_string(), |(_, text)| text.clone())
            }
            ExpectedTerm::Eof => "end of input".to_string(),
        }
    }

    /// The first name a rule says that is no rule, no tier and none of
    /// `tokens`, a lexer's, or that a `terminal` or `ignore` says and is
    /// none of `tokens`: refused at the name.
    pub fn unknown(&self, tokens: &[String]) -> Option<Error> {
        fn first<'i>(items: &'i [Item], bad: &dyn Fn(&str) -> bool) -> Option<(&'i str, At)> {
            items.iter().find_map(|item| match item {
                Item::Ref(name, pos) if bad(name) => Some((name.as_str(), *pos)),
                Item::Ref(..) | Item::Char(..) | Item::Text(..) | Item::Tier(_) | Item::Action(..) => None,
                Item::Opt(inner) | Item::Rep { items: inner, .. } => first(inner, bad),
                Item::Group(alts) => alts.iter().find_map(|alt| first(&alt.items, bad)),
                Item::Sep { item, sep, .. } => first(item, bad).or_else(|| first(sep, bad)),
                Item::Named(_, inner) => first(std::slice::from_ref(&**inner), bad),
            })
        }
        let rules = self.rules.iter().map(|rule| &rule.name);
        let tiers = self.rules.iter().flat_map(|rule| &rule.tiers).filter_map(|tier| tier.name.as_ref()).map(|n| &n.name);
        let names: Vec<&String> = rules.chain(tiers).chain(tokens).collect();
        let bad = |name: &str| !names.iter().any(|known| *known == name);
        let alts = self.rules.iter().flat_map(|rule| rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts));
        if let Some((name, pos)) = alts.clone().find_map(|alt| first(&alt.items, &bad)) {
            return Some(Error::new(pos, format!("`{name}` is no rule and no token of the lexer")));
        }
        let named = self.terminals.iter().map(|terminal| &terminal.token).chain(&self.ignores);
        named.into_iter().find(|n| !tokens.contains(&n.name)).map(|n| Error::new(n.pos, format!("`{}` is no token of the lexer", n.name)))
    }

    /// The first exact terminal of the rules no `terminal` declares,
    /// and where it is written: what the bridge is held to where it is
    /// strict ([`lower`](Self::lower)), and a grammar written apart
    /// from its lexer always, an exact character being tied to a token
    /// of the lexer by a `terminal` alone. What is said of it is
    /// [`names_no_token`].
    pub fn undeclared(&self) -> Option<(char, At)> {
        fn first(items: &[Item], declared: &BTreeSet<char>) -> Option<(char, At)> {
            items.iter().find_map(|item| match item {
                Item::Char(c, at) if !declared.contains(c) => Some((*c, *at)),
                Item::Char(..) | Item::Ref(..) | Item::Text(..) | Item::Tier(_) | Item::Action(..) => None,
                Item::Opt(inner) | Item::Rep { items: inner, .. } => first(inner, declared),
                Item::Group(alts) => alts.iter().find_map(|alt| first(&alt.items, declared)),
                Item::Sep { item, sep, .. } => first(item, declared).or_else(|| first(sep, declared)),
                Item::Named(_, inner) => first(std::slice::from_ref(&**inner), declared),
            })
        }
        let declared: BTreeSet<char> = self.terminals.iter().map(|t| t.exact).collect();
        let mut alts = self.rules.iter().flat_map(|rule| rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts));
        alts.find_map(|alt| first(&alt.items, &declared))
    }

    /// The rules with their tiers made nonterminals. Tiers stand
    /// loosest first, and after them the productions that are in none,
    /// which bind tightest. In a tier a production's own rule at its
    /// first or last place is the tier itself on the side its operators
    /// group to and the next tier on the other; anywhere else the rule
    /// is the whole of it.
    #[allow(clippy::type_complexity)]
    fn tiers(&self) -> Result<(Vec<(String, At, Alts)>, Vec<(String, String, Alts)>), Error> {
        let plain = |alts: &[Alt]| -> Alts { alts.iter().map(|alt| (alt.items.clone(), alt.label.clone())).collect() };
        let (mut rules, mut tiers) = (Vec::new(), Vec::new());
        // A tier that has a name, and the nonterminal it is.
        let mut named: Vec<(String, String)> = Vec::new();
        for rule in &self.rules {
            if rule.tiers.iter().any(|tier| tier.alts.is_empty()) {
                return Err(Error::new(rule.pos, "a tier is productions, at least one, and no tier"));
            }
            if rule.alts.is_empty() {
                let what = if rule.tiers.is_empty() {
                    "a rule needs at least one alternative"
                } else {
                    "after its tiers a rule needs the productions that are in none: what an operand is at its tightest"
                };
                return Err(Error::new(rule.pos, what));
            }
            if rule.tiers.is_empty() {
                rules.push((rule.name.clone(), rule.pos, plain(&rule.alts)));
                continue;
            }
            let tier_nt = |i: usize| if i == 0 { rule.name.clone() } else { format!("{}$lvl{i}", rule.name) };
            let tier_item = |i: usize| if i == 0 { Item::Ref(rule.name.clone(), rule.pos) } else { Item::Tier(tier_nt(i)) };
            for (i, tier) in rule.tiers.iter().enumerate() {
                if let Some(name) = &tier.name {
                    if self.rules.iter().any(|r| r.name == name.name) {
                        return Err(Error::new(name.pos, format!("tier `{}` has the same name as a rule", name.name)));
                    }
                    if named.iter().any(|(n, _)| *n == name.name) {
                        return Err(Error::new(name.pos, "two tiers have this name"));
                    }
                    named.push((name.name.clone(), tier_nt(i)));
                }
            }
            for (i, tier) in rule.tiers.iter().enumerate() {
                let mut alts = plain(&tier.alts);
                for (items, _) in &mut alts {
                    let own = |item: &Item| matches!(item.unnamed(), Item::Ref(id, _) if *id == rule.name);
                    // The tier in place of the rule, under its name if it has one.
                    let put = |item: &mut Item, tier: Item| match item {
                        Item::Named(_, inner) => **inner = tier,
                        other => *other = tier,
                    };
                    if items.is_empty() {
                        return Err(Error::new(rule.pos, "a production of a tier with nothing in it"));
                    }
                    if items.len() == 1 && own(&items[0]) {
                        return Err(Error::new(
                            rule.pos,
                            "a production of a tier that is the rule alone: the next tier is reached without one",
                        ));
                    }
                    let first = items.iter().position(|it| !matches!(it.unnamed(), Item::Action(..)));
                    let last = items.iter().rposition(|it| !matches!(it.unnamed(), Item::Action(..)));
                    if let Some(first) = first {
                        if own(&items[first]) {
                            put(&mut items[first], tier_item(if tier.assoc == Assoc::Left { i } else { i + 1 }));
                        }
                        if let Some(last) = last && last > first && own(&items[last]) {
                            put(&mut items[last], tier_item(if tier.assoc == Assoc::Right { i } else { i + 1 }));
                        }
                    }
                }
                alts.push((vec![tier_item(i + 1)], NEXT_TIER.to_string()));
                if i == 0 {
                    rules.push((rule.name.clone(), rule.pos, alts));
                } else {
                    tiers.push((tier_nt(i), rule.name.clone(), alts));
                }
            }
            tiers.push((tier_nt(rule.tiers.len()), rule.name.clone(), plain(&rule.alts)));
        }
        for (_, _, alts) in &mut rules {
            alts.iter_mut().for_each(|(items, _)| name_tiers(items, &named));
        }
        for (_, _, alts) in &mut tiers {
            alts.iter_mut().for_each(|(items, _)| name_tiers(items, &named));
        }
        Ok((rules, tiers))
    }

    /// The grammar's rows, and what can be refused of it before the
    /// engine sees them.
    pub fn lower(&self) -> Result<Lowered, Error> {
        fn text(items: &[Item]) -> Option<At> {
            items.iter().find_map(|item| match item {
                Item::Text(_, pos) => Some(*pos),
                Item::Action(..) | Item::Char(..) | Item::Ref(..) | Item::Tier(_) => None,
                Item::Opt(inner) | Item::Rep { items: inner, .. } => text(inner),
                Item::Group(alts) => alts.iter().find_map(|alt| text(&alt.items)),
                Item::Sep { item, sep, .. } => text(item).or_else(|| text(sep)),
                Item::Named(_, inner) => text(std::slice::from_ref(&**inner)),
            })
        }
        fn action(items: &[Item]) -> Option<At> {
            items.iter().find_map(|item| match item {
                Item::Action(action) => Some(action.pos),
                Item::Char(..) | Item::Ref(..) | Item::Text(..) | Item::Tier(_) => None,
                Item::Opt(inner) | Item::Rep { items: inner, .. } => action(inner),
                Item::Group(alts) => alts.iter().find_map(|alt| action(&alt.items)),
                Item::Sep { item, sep, .. } => action(item).or_else(|| action(sep)),
                Item::Named(_, inner) => action(std::slice::from_ref(&**inner)),
            })
        }
        let alts = self.rules.iter().flat_map(|rule| rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts));
        if self.semantics.is_none() && let Some(pos) = alts.clone().find_map(|alt| action(&alt.items)) {
            return Err(Error::new(pos, "`@name` is a semantic action: say `semantics;`"));
        }
        if let Some((at, names)) = &self.output {
            if self.semantics.is_none() {
                return Err(Error::new(*at, "`output` names the methods a session stops after: say `semantics;`"));
            }
            if names.is_empty() {
                return Err(Error::new(*at, "`output` names at least one action or production: `output start, end;`"));
            }
            let mut seen: Vec<&str> = Vec::new();
            for named in names {
                if seen.contains(&named.name.as_str()) {
                    return Err(Error::new(named.pos, format!("`output` names `{}` twice", named.name)));
                }
                seen.push(&named.name);
            }
        }
        if let Some(pos) = alts.clone().find_map(|alt| text(&alt.items)) {
            return Err(Error::new(pos, "text in a rule is a parser's: a grammar names a token, or a character a `terminal` declares"));
        }
        for rule in &self.rules {
            let all = || rule.tiers.iter().flat_map(|tier| &tier.alts).chain(&rule.alts);
            if all().count() > 1 && all().any(|alt| alt.label.is_empty()) {
                return Err(Error::new(
                    rule.pos,
                    format!("a production with no label is its rule's only one: label each of `{}`'s, `= \"name\"`", rule.name),
                ));
            }
            for alt in all() {
                check_label(&alt.label, alt.pos)?;
                check_names(&alt.items, true, true, &mut Vec::new())?;
            }
        }
        let (rules, tiers) = self.tiers()?;
        let Some(start) = &self.start else {
            return Err(Error::new(self.pos, "grammar! needs `start <rule>;`"));
        };
        let rule_names: BTreeSet<String> = rules.iter().map(|(name, _, _)| name.clone()).collect();
        if rule_names.len() != rules.len() {
            // Find the duplicate for a precise message.
            for (i, (name, pos, _)) in rules.iter().enumerate() {
                if rules[i + 1..].iter().any(|(other, _, _)| other == name) {
                    return Err(Error::new(*pos, "duplicate rule"));
                }
            }
            unreachable!()
        }
        if !rule_names.contains(&start.name) {
            return Err(Error::new(start.pos, "start names no rule"));
        }
        // What the macros are asked of rules, here for a handle too:
        // `skip` and `choose` name a rule, each once under its word.
        if !self.silents.is_empty() && self.semantics.is_none() {
            return Err(Error::new(
                self.silents[0].pos,
                "`silent` omits rules from `Semantics`: say `semantics;`",
            ));
        }
        let mut declared: Vec<(&str, &str)> = Vec::new();
        for (what, named) in self.skips.iter().map(|named| ("skip", named)).chain(self.chooses.iter().map(|named| ("choose", named))) {
            if !rule_names.contains(&named.name) {
                return Err(Error::new(named.pos, format!("`{what} {name}`: no such rule", name = named.name)));
            }
            if declared.contains(&(what, named.name.as_str())) {
                return Err(Error::new(named.pos, format!("`{what} {name}` is declared twice", name = named.name)));
            }
            declared.push((what, &named.name));
        }
        for named in &self.silents {
            if !rule_names.contains(&named.name) {
                return Err(Error::new(named.pos, format!("`silent {name}`: no such rule", name = named.name)));
            }
            if declared.contains(&("silent", named.name.as_str())) {
                return Err(Error::new(named.pos, format!("`silent {name}` is declared twice", name = named.name)));
            }
            if named.name == start.name {
                return Err(Error::new(named.pos, format!("`silent {name}`: the start rule cannot be silent", name = named.name)));
            }
            declared.push(("silent", &named.name));
        }

        // ---- the scanner↔parser bridge (C1's syntactic half) --------
        // Presence-gated: zero `terminal` declarations keep today's
        // linkage (payload markers only — pure-CFG grammars and formats
        // not yet migrated ride undeclared); any declaration opts the
        // WHOLE grammar into closure discipline. The value proof
        // (bijection + spellings) runs at runtime construction
        // (parso_core::compat::Bridge); these are the checks that can
        // be made here.
        // A grammar that asks for a reader over a lexer is tied to its
        // kinds by its payloads alone where it has no exact terminal: a
        // format whose every token carries something, protobuf's.
        let strict_bridge = !self.terminals.is_empty() || (self.reader.is_some() && self.tokens.is_some());
        if strict_bridge && self.tokens.is_none() {
            return Err(Error::new(
                self.pos,
                "terminal declarations need a `tokens <module>;` path — they name variants of a lexer!",
            ));
        }
        let (mut seen_char, mut seen_var) = (BTreeSet::new(), BTreeSet::new());
        for Terminal { exact: c, token } in &self.terminals {
            let id = &token.name;
            if !seen_char.insert(*c) {
                return Err(Error::new(token.pos, format!("terminal '{c}' is declared twice — one char, one token")));
            }
            if !seen_var.insert(id.clone()) {
                return Err(Error::new(token.pos, format!("`{id}` backs two terminals — one token, one terminal")));
            }
            if rule_names.contains(id) {
                return Err(Error::new(token.pos, format!("`{id}` is a rule, not a lexer token")));
            }
        }

        // Lower every rule, distributing groups first.
        let mut lowering = Lowering { rule_names: &rule_names, rows: Vec::new(), sugar: Vec::new(), token_refs: Vec::new(), counter: 0, fields: Vec::new() };
        let dup_pos = |rule: &str, label: &str, fallback: At| -> At {
            self.rules
                .iter()
                .find(|r| r.name == rule)
                .and_then(|r| {
                    r.tiers
                        .iter()
                        .flat_map(|t| &t.alts)
                        .chain(r.alts.iter())
                        .rev()
                        .find(|a| a.label == label)
                        .map(|a| a.pos)
                })
                .unwrap_or(fallback)
        };
        let mut seen_prods: std::collections::BTreeMap<String, BTreeSet<String>> = std::collections::BTreeMap::new();
        for (rule, pos, alts) in &rules {
            let seen = seen_prods.entry(rule.clone()).or_default();
            for (items, prod) in alts {
                if prod != NEXT_TIER && !seen.insert(prod.clone()) {
                    return Err(Error::new(*pos, format!("duplicate production `{prod}` in rule `{rule}`")));
                }
                let owner = (rule.clone(), prod.clone());
                let syms = lowering.seq(items, rule, &owner);
                let names = names_of(items);
                if !names.is_empty() {
                    lowering.fields.push((rule.clone(), prod.clone(), names));
                }
                lowering.row(rule, prod, syms);
            }
        }
        // The tiers of a rule are nonterminals of their own, and what sugar
        // lowers to in them is named after the rule.
        for (nt, rule, alts) in &tiers {
            let pos = self.rules.iter().find(|r| r.name == *rule).map_or(self.pos, |r| r.pos);
            let seen = seen_prods.entry(rule.clone()).or_default();
            for (items, prod) in alts {
                if prod != NEXT_TIER && !seen.insert(prod.clone()) {
                    return Err(Error::new(dup_pos(rule, prod, pos), format!("duplicate production `{prod}` in rule `{rule}`")));
                }
                let owner = (nt.clone(), prod.clone());
                let syms = lowering.seq(items, rule, &owner);
                let names = names_of(items);
                if !names.is_empty() {
                    lowering.fields.push((nt.clone(), prod.clone(), names));
                }
                lowering.row(nt, prod, syms);
            }
        }
        let Lowering { rows, sugar, token_refs, fields, .. } = lowering;
        // Where each production is written: a tier's are its
        // nonterminal's, as `tiers` names them.
        let mut places = Vec::new();
        for rule in &self.rules {
            let nt = |i: usize| if i == 0 { rule.name.clone() } else { format!("{}$lvl{i}", rule.name) };
            let tiers = rule.tiers.iter().enumerate().map(|(i, tier)| (nt(i), &tier.alts));
            for (nt, alts) in tiers.chain([(nt(rule.tiers.len()), &rule.alts)]) {
                places.extend(alts.iter().map(|alt| Place { nt: nt.clone(), label: alt.label.clone(), pos: alt.pos }));
            }
        }

        // Unreachable rules: the start's closure over NonTerm edges.
        let mut reach = BTreeSet::new();
        reach.insert(start.name.clone());
        let mut changed = true;
        while changed {
            changed = false;
            for (_, nt, _, syms) in &rows {
                if reach.contains(nt) {
                    for sym in syms {
                        if let Sym::NonTerm(n) = sym
                            && reach.insert(n.clone())
                        {
                            changed = true;
                        }
                    }
                }
            }
        }
        for (rule, pos, _) in &rules {
            if !reach.contains(rule) {
                return Err(Error::new(*pos, "unreachable rule"));
            }
        }

        // The bridge's vocabulary checks (still presence-gated): every
        // exact char the rules use is declared, at the char, every
        // declaration is used, and a variant cannot be both an exact
        // terminal and a payload.
        if strict_bridge {
            let used: BTreeSet<char> = rows
                .iter()
                .flat_map(|(_, _, _, syms)| syms.iter())
                .filter_map(|s| match s {
                    Sym::Exact(c) => Some(*c),
                    _ => None,
                })
                .collect();
            if let Some((c, at)) = self.undeclared() {
                return Err(Error::new(at, names_no_token(c, None)));
            }
            for Terminal { exact: c, token } in &self.terminals {
                let id = &token.name;
                if !used.contains(c) {
                    return Err(Error::new(
                        token.pos,
                        format!("terminal '{c}' (`{id}`) is declared but no rule uses it — dead vocabulary"),
                    ));
                }
                if token_refs.contains(id) {
                    return Err(Error::new(
                        token.pos,
                        format!("`{id}` cannot be both an exact terminal and a payload (it is also used bare in a rule)"),
                    ));
                }
            }
        }
        Ok(Lowered {
            name: self.name.clone(),
            pos: self.pos,
            start: start.name.clone(),
            rules,
            tiers,
            rows,
            token_refs,
            strict_bridge,
            places,
            sugar,
            fields,
        })
    }
}

/// What is said of an exact terminal no `terminal` declares: the
/// character, and the token to say — the lexer's that spells it where
/// one is known to the one refusing, `…` where none is.
pub fn names_no_token(c: char, token: Option<&str>) -> String {
    match token {
        Some(token) => format!("'{c}' names no token: say `terminal '{c}' = {token};`"),
        None => format!("'{c}' names no token: say `terminal '{c}' = …;`"),
    }
}

/// The engine's grammar over a lowered grammar's own names: what every
/// proof and table is of.
pub(crate) type Built<'a> = parso_core::cfg::Grammar<char, &'a str, &'a str, &'a str, &'a str>;

fn sym_ref(s: &Sym<char, String, String>) -> Sym<char, &str, &str> {
    match s {
        Sym::Exact(c) => Sym::Exact(*c),
        Sym::Payload(p) => Sym::Payload(p.as_str()),
        Sym::NonTerm(n) => Sym::NonTerm(n.as_str()),
    }
}

/// What a grammar is served by: the forest engine, or the LR(1)
/// tables — and, where the tables are asked for, what is said of a
/// grammar that is proven unambiguous but not LR(1).
#[derive(Clone, Copy)]
pub enum By {
    /// The forest engine may serve it: a grammar proven unambiguous by
    /// any proof — LR(1) or the noncanonical test — is taken.
    Forest,
    /// The tables serve it, and nothing else: a grammar that is not
    /// LR(1) is refused, `instead` said of what would parse it.
    Tables(&'static str),
}

/// The LR(1) construction run once: the tables and the canonical state
/// count where it gave them, or where it stopped. What a report says
/// of the tables, and what a refusal says of where they stop.
#[derive(Debug)]
struct Construction<'a> {
    /// The tables, where the construction gave them — a grammar can be
    /// refused (an empty language) with tables that build.
    lr: Option<Lr<char, &'a str, &'a str, &'a str>>,
    /// The canonical states the tables are merged from, where it gave
    /// them.
    canonical: usize,
    /// Where the construction stopped, where it gave no tables.
    refusal: Option<Refusal<char, &'a str, &'a str>>,
}

/// A grammar proved unambiguous: the grammar it was proved of, the
/// certificate of what proved it, and the construction's own result —
/// the tables where it gave them, where it stopped where it did not.
#[derive(Debug)]
pub struct Proven<'a> {
    /// The grammar, over the lowered grammar's own names: what every
    /// proof and table here is of.
    grammar: parso_core::cfg::Grammar<char, &'a str, &'a str, &'a str, &'a str>,
    start: &'a str,
    pub certificate: Certificate<char, &'a str, &'a str, &'a str>,
    construction: Construction<'a>,
}

/// A grammar refused: why, in the grammar's own words, and what was
/// known of it when it was — the certificate, and the construction's
/// own result where the grammar built.
#[derive(Debug)]
pub struct Unproven<'a> {
    /// The refusal.
    pub error: Error,
    /// What was established: `None` where the grammar did not build.
    pub certificate: Option<Certificate<char, &'a str, &'a str, &'a str>>,
    construction: Construction<'a>,
}

impl Lowered {
    /// The grammar built and validated: the same engine a program runs.
    pub(crate) fn built(&self) -> Result<Built<'_>, Error> {
        let rows = self
            .rows
            .iter()
            .map(|(node, nt, prod, syms)| (node.as_str(), nt.as_str(), prod.as_deref(), syms.iter().map(sym_ref).collect()));
        let grammar = match parso_core::cfg::Grammar::from_prods(rows) {
            Ok(g) => g,
            Err(e) => return Err(Error::new(self.pos, format!("the grammar fails construction: {e}"))),
        };
        if let Err(e) = grammar.validate(&self.start.as_str()) {
            return Err(Error::new(self.pos, format!("the grammar fails validation: {e}")));
        }
        Ok(grammar)
    }

    /// The grammar's whole proof, one call: the grammar built and
    /// checked, the LR(1) construction run once, the certificate of
    /// what that leaves, and the refusal — in the grammar's own words —
    /// of a grammar that is not proven, or, `by` the tables, that they
    /// do not serve.
    ///
    /// An ambiguous grammar is refused, never resolved silently. A
    /// grammar that derives nothing is refused first. One whose LR(1)
    /// tables have no conflict is unambiguous and needs no more. One
    /// with a conflict, or past the state limit, must pass a stronger
    /// test that looks further ahead than one token; what no test
    /// clears is refused, with an input that has two trees where the
    /// search finds one. A search that finds none within its bound is
    /// not taken as proof.
    ///
    /// `spelling` is what a parser's exact terminals stand for, each as
    /// it is to be shown; one that has none is shown as its character.
    /// Nothing is worked out for a grammar that is proven. `model` is
    /// the grammar this was lowered of — its word tables are what a
    /// refusal says a terminal by ([`Grammar::said`]).
    pub fn prove(&self, model: &Grammar, spelling: &[(char, String)], by: By) -> Result<Proven<'_>, Unproven<'_>> {
        let none = || Construction { lr: None, canonical: 0, refusal: None };
        let rows = self
            .rows
            .iter()
            .map(|(node, nt, prod, syms)| (node.as_str(), nt.as_str(), prod.as_deref(), syms.iter().map(sym_ref).collect()));
        let grammar = match parso_core::cfg::Grammar::from_prods(rows) {
            Ok(grammar) => grammar,
            Err(e) => return Err(Unproven { error: Error::new(self.pos, format!("the grammar fails construction: {e}")), certificate: None, construction: none() }),
        };
        let start = self.start.as_str();
        let built = match grammar.checked(&start) {
            Ok(built) => built,
            Err(e) => return Err(Unproven { error: Error::new(self.pos, format!("the grammar fails validation: {e}")), certificate: None, construction: none() }),
        };
        // The construction once, for the tables, the certificate and
        // whatever a refusal says of where it stopped.
        let construction = match Lr::compile(&built) {
            Ok((lr, canonical)) => Construction { lr: Some(lr), canonical, refusal: None },
            Err(refusal) => Construction { lr: None, canonical: 0, refusal: Some(refusal) },
        };
        let certificate = built.certify(construction.lr.is_some());
        let instead = match by {
            By::Forest => None,
            By::Tables(instead) => Some(instead),
        };
        match crate::refusal::refusal(self, model, &built, &certificate, spelling, instead, construction.refusal.as_ref()) {
            Some(error) => Err(Unproven { error, certificate: Some(certificate), construction }),
            None => Ok(Proven { grammar, start: self.start.as_str(), certificate, construction }),
        }
    }
}

impl<'a> Proven<'a> {
    /// The grammar, checked: what every proof and table here is of. The
    /// grammar is the one `prove` checked and holds; this is that
    /// checked view of it, made again.
    pub fn built(&self) -> Checked<'_, char, &'a str, &'a str, &'a str, &'a str> {
        self.grammar.checked(&self.start).expect("the grammar was checked when it was proved")
    }

    /// The parse plan of the grammar: what one token of lookahead
    /// decides in it, and where it doesn't.
    pub fn plan(&self) -> parso_core::gplan::ParsePlan<char, &'a str, &'a str, &'a str> {
        self.built().plan()
    }

    /// The LR(1) tables, where the construction gave them.
    pub fn tables(self) -> Option<Lr<char, &'a str, &'a str, &'a str>> {
        self.construction.lr
    }

    /// The canonical states the tables are merged from; 0 where the
    /// construction gave none.
    pub fn canonical_states(&self) -> usize {
        self.construction.canonical
    }

    /// Where the LR(1) construction stopped, where the grammar is
    /// proven unambiguous and the tables do not serve it.
    pub fn refused_at(&self) -> Option<&Refusal<char, &'a str, &'a str>> {
        self.construction.refusal.as_ref()
    }
}

impl<'a> Unproven<'a> {
    /// Where the LR(1) construction stopped, where it did: what `not
    /// LR(1)` says of the grammar. `None` where the grammar did not
    /// build.
    pub fn refused_at(&self) -> Option<&Refusal<char, &'a str, &'a str>> {
        self.construction.refusal.as_ref()
    }

    /// The LR(1) tables, where the construction gave them: a grammar
    /// can be refused — an empty language — with tables that build.
    pub fn tables(self) -> Option<Lr<char, &'a str, &'a str, &'a str>> {
        self.construction.lr
    }

    /// The canonical states the tables are merged from, where the
    /// construction gave them.
    pub fn canonical_states(&self) -> usize {
        self.construction.canonical
    }
}
