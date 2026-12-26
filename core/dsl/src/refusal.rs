//! Why a grammar is refused, in the words its author wrote it in.
//!
//! The engine refuses a lowered grammar, whose nonterminals are the
//! rules, a tier each (`expr$lvl2`), and what the sugar makes
//! (`list$rep3`), and whose exact terminals a parser's text may have
//! made private characters. What is said here is of the grammar as it
//! is written: a tier is its rule, `x*` is `x*`, a terminal its
//! spelling. And it says why: the two trees of an ambiguous sentence,
//! the place the LR(1) construction stops at with what is read to it,
//! the token that does not decide and the two moves, the productions
//! involved where they are written, and what to write instead.
//!
//! None of it is worked out for a grammar that is proven: only a
//! refusal pays for it.

use crate::grammar::{Item, Lowered, NEXT_TIER, Sugar};
use crate::{Error, At};
use parso_core::cfg::{Ast, Checked, Sym, Tok};
use parso_core::lr::{ExpectedTerm, Move, Refusal, Term};
use parso_core::nu::{Certificate, Position};

type S<'a> = Sym<char, &'a str, &'a str>;

/// A production, by its nonterminal and label.
type Prod = (String, String);

/// What a grammar is refused for, said in the words its author wrote it
/// in. `conflict` is where the LR(1) construction stopped, as
/// [`Lowered::prove`](crate::grammar::Lowered::prove) ran it: said only
/// of a grammar that is refused.
pub(crate) fn refusal(
    lowered: &Lowered,
    grammar: &crate::grammar::Grammar,
    built: &Checked<'_, char, &str, &str, &str, &str>,
    certificate: &Certificate<char, &str, &str, &str>,
    spelling: &[(char, String)],
    tables: Option<&str>,
    conflict: Option<&Refusal<char, &str, &str>>,
) -> Option<Error> {
    let said = Said { lowered, grammar, spelling };
    let permissive = "the DSL takes only grammars it proves unambiguous; `parso_core::cfg::Grammar` with the forest \
                      engine is the permissive tier";
    match certificate {
        Certificate::Lr1 => None,
        // Proven, but what parses it is the LR(1) tables: where they stop.
        Certificate::Noncanonical { .. } => {
            let instead = tables?;
            let mut notes = Vec::new();
            let mut involved = Vec::new();
            if let Some(Refusal::Conflict(c)) = conflict {
                notes.push(said.conflict(c));
                involved = said.moved(c);
            }
            notes.push(format!("the grammar is proven unambiguous, and {instead}"));
            let help = said.help(&involved, "the next token", false);
            Some(said.error(
                "the grammar is not LR(1), and its tree is built by LR(1) tables".to_string(),
                &involved,
                notes,
                help,
                "a production one token does not decide",
                "another production the same token does not decide",
            ))
        }
        Certificate::Cyclic(cycle) => {
            // The productions of the cycle, each its nonterminal's; the
            // rule it is in as it is written, a sugar's as its item.
            let involved: Vec<Prod> = cycle.iter().map(|(nt, prod)| (nt.to_string(), prod.unwrap_or("").to_string())).collect();
            let rule = said.nt(&cycle[0].0);
            let through: Vec<String> = involved.iter().map(|prod| said.prod(prod)).collect();
            let message = format!(
                "the grammar has a cycle: `{rule}` derives `{rule}` again through {}, so a sentence of `{rule}` has trees without number",
                through.join(", ")
            );
            let help = Some(format!(
                "a production of `{rule}` that is `{rule}` alone, or made of what derives the empty text, brings `{rule}` back to \
                 itself: give it a token, or drop it"
            ));
            Some(said.error(message, &involved, vec![permissive.to_string()], help, "a production of the cycle", "another production of the cycle"))
        }
        Certificate::EmptyLanguage => {
            Some(Error::new(lowered.pos, "the grammar derives no terminal string (empty language)"))
        }
        Certificate::Ambiguous(witness) => {
            let w = witness
                .iter()
                .map(|t| match t {
                    Tok::Exact(c) => said.exact(*c),
                    Tok::Payload(p) => p.to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ");
            let mut notes = Vec::new();
            let trees = built.grammar().parse_up_to(built.start(), |p: &&str| *p, witness, 2);
            let mut involved = Vec::new();
            if let [one, two, ..] = trees.as_slice() {
                let (mut a, mut b) = (said.tree(one, true, false), said.tree(two, true, false));
                if a == b {
                    (a, b) = (said.tree(one, true, true), said.tree(two, true, true));
                }
                notes.push(format!("it is read as\n    {a}\n  and as\n    {b}"));
                involved = said.diverge(one, two);
            }
            if let Some(Refusal::Conflict(c)) = conflict {
                notes.push(said.conflict(c));
                if involved.is_empty() {
                    involved = said.moved(c);
                }
            }
            notes.push(permissive.to_string());
            let message = format!("the grammar is ambiguous: `{w}` parses to two or more trees");
            let help = said.help(&involved, &format!("`{w}`"), true);
            Some(said.error(message, &involved, notes, help, "a production of a tree of it", "a production of another tree of it"))
        }
        Certificate::Unproven { conflict: positions, searched } => {
            let at = match positions {
                Some((x, y)) => format!(
                    "the positions `{}` and `{}` may be two trees of one sentence",
                    said.position(x),
                    said.position(y)
                ),
                None => "the proof ran out of budget".to_string(),
            };
            let message = format!(
                "cannot prove the grammar unambiguous: it is not LR(1), and {at}; no ambiguous string of up to \
                 {searched} tokens was found, which is not a proof"
            );
            let mut notes = Vec::new();
            let mut involved = Vec::new();
            match conflict {
                Some(Refusal::Conflict(c)) => {
                    notes.push(said.conflict(c));
                    involved = said.moved(c);
                }
                Some(Refusal::States(states)) => {
                    notes.push(format!("the LR(1) construction was stopped at {states} states"))
                }
                None => {}
            }
            notes.push(permissive.to_string());
            let help = said.help(&involved, "the next token", false);
            Some(said.error(
                message,
                &involved,
                notes,
                help,
                "a production one token does not decide",
                "another production the same token does not decide",
            ))
        }
    }
}

/// The grammar's names as the grammar says them.
struct Said<'l> {
    lowered: &'l Lowered,
    /// The grammar as it is written, its word tables what a terminal is
    /// said by ([`Grammar::said`](crate::grammar::Grammar::said)).
    grammar: &'l crate::grammar::Grammar,
    spelling: &'l [(char, String)],
}

/// The shape of an operator's production: its own rule at one end or
/// both, terminals beside it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Operator {
    Infix,
    Prefix,
    Postfix,
}

impl Said<'_> {
    /// An exact terminal as an error shows it: the grammar's one
    /// wording of a terminal, by its `label` words where one is
    /// declared, else the terminal itself in quotes.
    fn exact(&self, c: char) -> String {
        self.grammar.said(&ExpectedTerm::Term(Term::Exact::<char, &str>(c)))
    }

    /// An exact terminal as a rule writes it: a parser's text in double
    /// quotes, a grammar's character in single ones.
    fn written(&self, c: char) -> String {
        match self.spelling.iter().find(|(exact, _)| *exact == c) {
            Some((_, shown)) => match shown.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
                Some(text) => format!("{text:?}"),
                None => shown.clone(),
            },
            None => format!("'{c}'"),
        }
    }

    fn sugar(&self, nt: &str) -> Option<&Sugar> {
        self.lowered.sugar.iter().find(|sugar| sugar.nt == nt)
    }

    /// The rule a nonterminal is written in: a tier's or the sugar's.
    fn rule_of<'n>(&'n self, nt: &'n str) -> &'n str {
        self.lowered.origin(nt).0
    }

    /// A nonterminal as it is written: a rule by its name, a tier by its
    /// rule's, the sugar as the item it is.
    fn nt(&self, nt: &str) -> String {
        match self.sugar(nt) {
            Some(sugar) => self.item(&sugar.item),
            None => self.rule_of(nt).to_string(),
        }
    }

    fn sym(&self, sym: &S<'_>) -> String {
        match sym {
            Sym::Exact(c) => self.exact(*c),
            Sym::Payload(p) => p.to_string(),
            Sym::NonTerm(n) => self.nt(n),
        }
    }

    fn syms(&self, syms: &[S<'_>]) -> String {
        match syms.is_empty() {
            true => "nothing".to_string(),
            false => syms.iter().map(|sym| self.sym(sym)).collect::<Vec<_>>().join(" "),
        }
    }

    /// An item as a rule writes it.
    fn item(&self, item: &Item) -> String {
        let inner = |items: &[Item], post: &str| match items {
            [one @ (Item::Char(..) | Item::Ref(..) | Item::Text(..) | Item::Tier(_))] => format!("{}{post}", self.item(one)),
            _ => format!("( {} ){post}", self.items(items)),
        };
        match item {
            Item::Char(c, _) => self.written(*c),
            Item::Ref(name, _) => name.clone(),
            Item::Text(text, _) => format!("{text:?}"),
            Item::Tier(nt) => self.rule_of(nt).to_string(),
            Item::Action(action) => format!("@{}", action.name),
            Item::Opt(items) => inner(items, "?"),
            Item::Rep { items, plus } => inner(items, if *plus { "+" } else { "*" }),
            Item::Group(alts) => format!("( {} )", alts.iter().map(|alt| self.items(&alt.items)).collect::<Vec<_>>().join(" | ")),
            Item::Sep { item, sep, plus, trailing } => {
                let word = match (plus, trailing) {
                    (false, false) => "sep",
                    (true, false) => "sep1",
                    (false, true) => "sep_trailing",
                    (true, true) => "sep1_trailing",
                };
                format!("{word}({}, {})", self.items(item), self.items(sep))
            }
            Item::Named(name, inner) => format!("{}:{}", name.name, self.item(inner)),
        }
    }

    fn items(&self, items: &[Item]) -> String {
        items.iter().map(|item| self.item(item)).collect::<Vec<_>>().join(" ")
    }

    /// The symbols of the production `(nt, label)`.
    fn row(&self, nt: &str, label: &str) -> Option<Vec<S<'_>>> {
        self.lowered.rows.iter().find(|(_, n, prod, _)| n == nt && prod.as_deref() == Some(label)).map(|(_, _, _, syms)| {
            syms.iter()
                .map(|sym| match sym {
                    Sym::Exact(c) => Sym::Exact(*c),
                    Sym::Payload(p) => Sym::Payload(p.as_str()),
                    Sym::NonTerm(n) => Sym::NonTerm(n.as_str()),
                })
                .collect()
        })
    }

    /// The label of the production of `nt` that is `rhs`.
    fn label_of(&self, nt: &str, rhs: &[S<'_>]) -> Option<String> {
        let same = |row: &[Sym<char, String, String>]| {
            row.len() == rhs.len()
                && row.iter().zip(rhs).all(|(a, b)| match (a, b) {
                    (Sym::Exact(x), Sym::Exact(y)) => x == y,
                    (Sym::Payload(x), Sym::Payload(y)) | (Sym::NonTerm(x), Sym::NonTerm(y)) => x == y,
                    _ => false,
                })
        };
        self.lowered.rows.iter().find(|(_, n, _, syms)| n == nt && same(syms)).and_then(|(_, _, prod, _)| prod.clone())
    }

    /// Whether the label is one a rule wrote, not the sugar's or a
    /// tier's step to the next.
    fn written_label(&self, nt: &str, label: &str) -> bool {
        self.sugar(nt).is_none() && label != NEXT_TIER
    }

    /// `lhs → rhs ("label")`.
    fn production(&self, nt: &str, label: Option<&str>, rhs: &[S<'_>]) -> String {
        let shown = format!("{} → {}", self.nt(nt), self.syms(rhs));
        match label {
            Some(label) if self.written_label(nt, label) => format!("`{shown}` (\"{label}\")"),
            Some(NEXT_TIER) => format!("`{shown}` (a tier's step to the next)"),
            _ => format!("`{shown}`"),
        }
    }

    fn prod(&self, (nt, label): &Prod) -> String {
        let rhs = self.row(nt, label).unwrap_or_default();
        self.production(nt, Some(label), &rhs)
    }

    fn position(&self, pos: &Position<char, &str, &str>) -> String {
        let mut parts: Vec<String> = pos.rhs.iter().map(|sym| self.sym(sym)).collect();
        parts.insert(pos.dot.min(parts.len()), "•".to_string());
        format!("{} → {}", pos.lhs.map_or("start".to_string(), |lhs| self.nt(lhs)), parts.join(" "))
    }

    /// The production a rule wrote that `prod` is or is in: the sugar's
    /// is the production it is written in.
    fn written_prod(&self, (nt, label): &Prod) -> Option<Prod> {
        if let Some(sugar) = self.sugar(nt) {
            return self.written_prod(&sugar.owner);
        }
        (label != NEXT_TIER).then(|| (nt.clone(), label.clone()))
    }

    /// Where a production is written: its label, or, for a tier's step
    /// to the next, its rule.
    fn place(&self, prod: &Prod) -> At {
        let lowered = self.lowered;
        match self.written_prod(prod) {
            Some((nt, label)) => lowered.places.iter().find(|place| place.nt == nt && place.label == label).map(|place| place.pos),
            None => None,
        }
        .or_else(|| {
            let rule = self.rule_of(&prod.0);
            lowered.rules.iter().find(|(name, _, _)| name == rule).map(|(_, pos, _)| *pos)
        })
        .unwrap_or(lowered.pos)
    }

    /// A tree of the witness: each production a level in parentheses,
    /// the sugar and a tier's step to the next none of their own. With
    /// `labelled` each production says its label, `label(…)`, and the
    /// sugar is `[…]`, for two trees that are otherwise shown alike.
    fn tree(&self, ast: &Ast<&str, &str, &str>, top: bool, labelled: bool) -> String {
        let Ast::NonTerminal { node, prod, children } = ast else {
            let Ast::Terminal(p) = ast else { unreachable!() };
            return p.to_string();
        };
        let syms = self.row(node, prod).unwrap_or_default();
        let transparent = !self.written_label(node, prod);
        // What a node of none of its own is alone is as high as it is.
        let high = top && transparent && syms.len() == 1;
        let mut children = children.iter();
        let parts: Vec<String> = syms
            .iter()
            .filter_map(|sym| match sym {
                Sym::Exact(c) => Some(self.exact(*c)),
                Sym::Payload(_) | Sym::NonTerm(_) => children.next().map(|child| self.tree(child, high, labelled)),
            })
            .filter(|part| !part.is_empty())
            .collect();
        let inner = parts.join(" ");
        match (labelled, transparent) {
            (true, true) if prod != &NEXT_TIER => format!("[{inner}]"),
            (true, false) => format!("{prod}({inner})"),
            _ if transparent || top || parts.len() <= 1 => inner,
            _ => format!("({inner})"),
        }
    }

    /// How many tokens a tree is.
    fn width(&self, ast: &Ast<&str, &str, &str>) -> usize {
        match ast {
            Ast::Terminal(_) => 1,
            Ast::NonTerminal { node, prod, children } => {
                let exact = self.row(node, prod).map_or(0, |syms| syms.iter().filter(|sym| matches!(sym, Sym::Exact(_))).count());
                exact + children.iter().map(|child| self.width(child)).sum::<usize>()
            }
        }
    }

    /// The productions where two trees of one sentence part: the
    /// highest node where they differ, a tier's steps passed through.
    fn diverge(&self, a: &Ast<&str, &str, &str>, b: &Ast<&str, &str, &str>) -> Vec<Prod> {
        fn through<'t, 'a>(mut ast: &'t Ast<&'a str, &'a str, &'a str>) -> &'t Ast<&'a str, &'a str, &'a str> {
            while let Ast::NonTerminal { prod, children, .. } = ast
                && *prod == NEXT_TIER
                && children.len() == 1
            {
                ast = &children[0];
            }
            ast
        }
        let (a, b) = (through(a), through(b));
        let (Ast::NonTerminal { node: na, prod: pa, children: ca }, Ast::NonTerminal { node: nb, prod: pb, children: cb }) = (a, b)
        else {
            return Vec::new();
        };
        if (na, pa) != (nb, pb) {
            return vec![(na.to_string(), pa.to_string()), (nb.to_string(), pb.to_string())];
        }
        let alike = ca.len() == cb.len() && ca.iter().zip(cb).all(|(x, y)| self.width(x) == self.width(y));
        match ca.iter().zip(cb).find(|(x, y)| x != y) {
            Some((x, y)) if alike => self.diverge(x, y),
            _ => vec![(na.to_string(), pa.to_string())],
        }
    }

    /// The productions of a conflict's two moves: the one that ends, and
    /// for a shift each the token goes on in after what is read.
    fn moved(&self, conflict: &parso_core::lr::Conflict<char, &str, &str>) -> Vec<Prod> {
        let mut prods = Vec::new();
        for one in &conflict.moves {
            match one {
                Move::Reduce { lhs, rhs } => prods.extend(self.label_of(lhs, rhs).map(|label| (lhs.to_string(), label))),
                Move::Shift => prods.extend(self.goes_on(conflict).into_iter().map(|(nt, label, _)| (nt, label))),
                Move::Accept => {}
            }
        }
        prods
    }

    /// The productions a shift of the conflict's token may go on in: its
    /// token after a part of it that ends what is read. The dot is where.
    fn goes_on(&self, conflict: &parso_core::lr::Conflict<char, &str, &str>) -> Vec<(String, String, usize)> {
        let next: S<'_> = match &conflict.lookahead {
            ExpectedTerm::Term(Term::Exact(c)) => Sym::Exact(*c),
            ExpectedTerm::Term(Term::Payload(p)) => Sym::Payload(*p),
            ExpectedTerm::Eof => return Vec::new(),
        };
        let rows: Vec<(&str, &str, Vec<S<'_>>)> = self
            .lowered
            .rows
            .iter()
            .filter_map(|(_, nt, prod, _)| prod.as_deref().map(|label| (nt.as_str(), label, self.row(nt, label).unwrap_or_default())))
            .collect();
        let mut found = Vec::new();
        // Nonterminals begun after what is read: where none goes on with
        // the token, one of theirs begins with it.
        let mut begun: Vec<&str> = Vec::new();
        for (nt, label, syms) in &rows {
            for dot in 1..syms.len() {
                if !conflict.prefix.ends_with(&syms[..dot]) {
                    continue;
                }
                match &syms[dot] {
                    sym if *sym == next => found.push((nt.to_string(), label.to_string(), dot)),
                    Sym::NonTerm(n) if !begun.contains(n) => begun.push(n),
                    _ => {}
                }
            }
        }
        if !found.is_empty() {
            return found;
        }
        let mut at = 0;
        while at < begun.len() {
            for (nt, _, syms) in &rows {
                if *nt == begun[at]
                    && let Some(Sym::NonTerm(n)) = syms.first()
                    && !begun.contains(n)
                {
                    begun.push(n);
                }
            }
            at += 1;
        }
        for (nt, label, syms) in &rows {
            if begun.contains(nt) && syms.first() == Some(&next) {
                found.push((nt.to_string(), label.to_string(), 0));
            }
        }
        found
    }

    /// Where the LR(1) construction stops: what is read to there, the
    /// token next, and the two things to do.
    fn conflict(&self, conflict: &parso_core::lr::Conflict<char, &str, &str>) -> String {
        let token = self.grammar.said(&conflict.lookahead);
        let shift = || {
            let on: Vec<String> = self
                .goes_on(conflict)
                .iter()
                .map(|(nt, label, dot)| {
                    let rhs = self.row(nt, label).unwrap_or_default();
                    let mut parts: Vec<String> = rhs.iter().map(|sym| self.sym(sym)).collect();
                    parts.insert(*dot, "•".to_string());
                    let shown = format!("{} → {}", self.nt(nt), parts.join(" "));
                    match self.written_label(nt, label) {
                        true => format!("`{shown}` (\"{label}\")"),
                        false => format!("`{shown}`"),
                    }
                })
                .collect();
            match on.is_empty() {
                true => format!("read {token}"),
                false => format!("read {token}, going on in {}", on.join(" or ")),
            }
        };
        let moves = conflict.moves.each_ref().map(|one| match one {
            Move::Shift => shift(),
            Move::Accept => "end the input".to_string(),
            Move::Reduce { lhs, rhs } => format!("end {}", self.production(lhs, self.label_of(lhs, rhs).as_deref(), rhs)),
        });
        let after = match conflict.prefix.is_empty() {
            true => "at the start".to_string(),
            false => format!("after `{}`", self.syms(&conflict.prefix)),
        };
        format!(
            "one token of lookahead does not decide: {after}, with {token} next, the LR(1) tables can\n    {}\n  or\n    {}",
            moves[0], moves[1]
        )
    }

    /// The shape of an operator, where the production is one of its
    /// rule's: the rule at its first place, its last, or both, with
    /// something else beside.
    fn operator(&self, (nt, label): &Prod) -> Option<Operator> {
        let syms = self.row(nt, label)?;
        let rule = self.rule_of(nt);
        let own = |sym: Option<&S<'_>>| matches!(sym, Some(Sym::NonTerm(n)) if self.rule_of(n) == rule && self.sugar(n).is_none());
        if syms.len() < 2 {
            return None;
        }
        let (first, last) = (own(syms.first()), own(syms.last()));
        // What stands between is the operator's own: the rule there is
        // a whole of its own, as in a dangling `else`, and no tier says
        // how that groups.
        let between = &syms[usize::from(first)..syms.len() - usize::from(last)];
        let inner = between.iter().any(|sym| matches!(sym, Sym::NonTerm(n) if self.rule_of(n) == rule));
        match (first, last) {
            _ if inner => None,
            (true, true) if syms.len() >= 3 => Some(Operator::Infix),
            (false, true) => Some(Operator::Prefix),
            (true, false) => Some(Operator::Postfix),
            _ => None,
        }
    }

    /// A production as its rule writes it: `items = "label"`.
    fn as_written(&self, (nt, label): &Prod) -> Option<String> {
        let alts = self.lowered.rules.iter().find(|(name, _, _)| name == nt).map(|(_, _, alts)| alts);
        let alts = alts.or_else(|| self.lowered.tiers.iter().find(|(tier, _, _)| tier == nt).map(|(_, _, alts)| alts))?;
        let (items, _) = alts.iter().find(|(_, l)| l == label)?;
        Some(format!("{} = \"{label}\"", self.items(items)))
    }

    /// What to write instead: a tier where the productions are operators
    /// of one rule, one of two that are the same once, or else a
    /// rewrite of one of them so that `decides` decides.
    fn help(&self, involved: &[Prod], decides: &str, ambiguous: bool) -> Option<String> {
        let mut prods: Vec<Prod> = Vec::new();
        for prod in involved.iter().filter_map(|prod| self.written_prod(prod)) {
            if !prods.contains(&prod) {
                prods.push(prod);
            }
        }
        let written: Vec<String> = prods.iter().filter_map(|prod| self.as_written(prod)).collect();
        if written.len() != prods.len() || prods.is_empty() {
            return None;
        }
        // The same production twice, by two labels.
        let body = |w: &String| w.rsplit_once(" = ").map(|(items, _)| items.to_string()).unwrap_or_default();
        if let [a, b] = written.as_slice()
            && body(a) == body(b)
            && self.rule_of(&prods[0].0) == self.rule_of(&prods[1].0)
        {
            return Some(format!(
                "`{}` is written twice, as \"{}\" and as \"{}\": one of them is enough",
                body(a),
                prods[0].1,
                prods[1].1
            ));
        }
        let rule = self.rule_of(&prods[0].0).to_string();
        let shapes: Vec<Option<Operator>> = prods.iter().map(|prod| self.operator(prod)).collect();
        if shapes.iter().all(Option::is_some) && prods.iter().all(|(nt, _)| self.rule_of(nt) == rule) {
            let tier = |shape: Operator| if shape == Operator::Prefix { "right" } else { "left" };
            if let ([one], [Some(Operator::Infix)]) = (written.as_slice(), shapes.as_slice()) {
                return Some(format!(
                    "say how \"{}\" groups by a tier at the head of `rule {rule} {{ … }}`: `left {{ {one} }}` groups \
                     it to the left, `right {{ … }}` to the right, and `none {{ … }}` not at all",
                    prods[0].1
                ));
            }
            let tiers: Vec<String> =
                written.iter().zip(&shapes).map(|(w, shape)| format!("{} {{ {w} }}", tier(shape.expect("all are")))).collect();
            return Some(format!(
                "put them in tiers at the head of `rule {rule} {{ … }}`, the loosest first, each `left`, `right` or \
                 `none` as it groups (a prefix operator in a `right` one, a postfix one in a `left`): `{}`; the order \
                 of the tiers is how tightly each binds",
                tiers.join(" ")
            ));
        }
        let labels: Vec<String> = prods.iter().map(|(_, label)| format!("\"{label}\"")).collect();
        let those = match labels.as_slice() {
            [one] => format!("the production {one}"),
            [init @ .., last] => format!("one of the productions {} and {last}", init.join(", ")),
            [] => unreachable!(),
        };
        Some(match ambiguous {
            true => format!("rewrite {those} so that only one tree derives {decides}"),
            false => format!(
                "rewrite {those} so that {decides} decides between them: a rule of its own for what they share, or a \
                 token that tells them apart sooner"
            ),
        })
    }

    /// The refusal, at the first production involved and labelled at
    /// each other.
    fn error(&self, message: String, involved: &[Prod], notes: Vec<String>, help: Option<String>, first: &str, other: &str) -> Error {
        let mut places: Vec<(At, String)> = Vec::new();
        let mut seen: Vec<Prod> = Vec::new();
        for prod in involved {
            if seen.contains(prod) {
                continue;
            }
            seen.push(prod.clone());
            let what = if places.is_empty() { first } else { other };
            places.push((self.place(prod), format!("{what}: {}", self.prod(prod))));
        }
        let mut error = Error::new(places.first().map_or(self.lowered.pos, |(pos, _)| *pos), message);
        if !places.is_empty() {
            error.label = places.remove(0).1;
        }
        error.labels = places.into_iter().map(|(at, said)| (at.into(), said)).collect();
        error.notes = notes;
        error.help = help;
        error
    }
}
