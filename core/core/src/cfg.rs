//! The reversible context-free parser's grammar IR and validation —
//! a port of `contextFree` from Askar Safin's `Lex.hs`.
//!
//! A grammar maps `node → nonterminal → production → [symbol]`:
//!
//! * a **node** is a semantic type (e.g. "expression"); several
//!   nonterminals per node express precedence layers for the same type;
//! * a production is named (`Some`) or is the node's **link**
//!   (`None`): a production containing exactly one nonterminal
//!   reference, optionally wrapped in literal tokens. In a multi-
//!   nonterminal node, links must form a single cycle — this is what
//!   makes printing produce minimal parentheses later;
//! * symbols are [`Sym::Exact`] (match a fixed token), [`Sym::Payload`]
//!   (match any payload with this name, via a conversion function),
//!   [`Sym::NonTerm`] (recurse).
//!
//! Validation rejects: duplicate nonterminal names across nodes,
//! duplicate production names within a node, dangling nonterminal
//! references, a missing start symbol, empty nodes, and link-cycle
//! violations — the same checks, in the same priority order, as
//! `ContextFreeCtorError` in `Lex.hs`.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

/// A symbol on the right-hand side of a production.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Sym<Ex, Pn, Nt> {
    /// Matches exactly the token `Exact` (`E` in `Lex.hs`).
    Exact(Ex),
    /// Matches a payload token whose payload converts to this name
    /// (`P` in `Lex.hs`).
    Payload(Pn),
    /// A nonterminal reference (`N` in `Lex.hs`).
    NonTerm(Nt),
}

/// An input token: either a fixed token or a payload
/// (`Token` in `Lex.hs`: `Empty empty | Payload payload`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tok<Ex, Pl> {
    Exact(Ex),
    Payload(Pl),
}

/// A parse result — a *semantic* tree: it records nodes and production
/// names, never the nonterminal a subtree was parsed at. That omission
/// is what makes minimal-parenthesis printing possible.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ast<Pl, Nd, Pr> {
    Terminal(Pl),
    NonTerminal {
        node: Nd,
        prod: Pr,
        children: Vec<Ast<Pl, Nd, Pr>>,
    },
}

/// A tree is dropped from a list of the subtrees still to drop, not by
/// recursion: one as deep as its input is long would take the stack.
impl<Pl, Nd, Pr> Drop for Ast<Pl, Nd, Pr> {
    fn drop(&mut self) {
        let Ast::NonTerminal { children, .. } = self else { return };
        if children.iter().all(Ast::is_flat) {
            return;
        }
        let mut rest = std::mem::take(children);
        while let Some(mut tree) = rest.pop() {
            if let Ast::NonTerminal { children, .. } = &mut tree {
                rest.append(children);
            }
        }
    }
}

impl<Pl, Nd, Pr> Ast<Pl, Nd, Pr> {
    /// A terminal, or a node of terminals only.
    fn is_flat(&self) -> bool {
        match self {
            Ast::Terminal(_) => true,
            Ast::NonTerminal { children, .. } => children.iter().all(|c| matches!(c, Ast::Terminal(_))),
        }
    }
}

/// Grammar validation and construction errors
/// (`ContextFreeCtorError` in `Lex.hs`; ambiguity is reported apart,
/// by [`Grammar::check_ambiguity`] and [`Grammar::certify`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CfgError<Nt, Pr, Nd> {
    /// `ContextFreeCtorNTsAreNotUnique` — the same nonterminal name
    /// under two different nodes.
    NtsNotUnique(Nt),
    /// `ContextFreeCtorProdsAreNotUnique` — a production name used
    /// twice within one node (or the same (nt, production) key twice).
    ProdsNotUnique(Nd, Option<Pr>),
    /// `ContextFreeCtorNTNotFound` — a `NonTerm` reference to a
    /// nonterminal that does not exist.
    NtNotFound(Nt),
    /// `ContextFreeCtorStartNotFound` — start symbol is not a
    /// nonterminal of the grammar.
    StartNotFound(Nt),
    /// `ContextFreeCtorNoNTs` — a node with no nonterminals.
    NoNts(Nd),
    /// `ContextFreeCtorNothingInSingleNT` — a single-nonterminal node
    /// must not have a link production.
    NothingInSingleNt(Nd, Nt),
    /// `ContextFreeCtorNoNothing` — in a multi-nonterminal node every
    /// nonterminal needs a link production.
    NoNothing(Nd, Nt),
    /// `ContextFreeCtorLinkContainsInfo` — link productions must not
    /// contain payload symbols.
    LinkContainsInfo(Nd, Nt),
    /// `ContextFreeCtorThereShouldBeExactlyOneNTInLink`.
    NotExactlyOneNtInLink(Nd, Nt),
    /// `ContextFreeCtorLinkPointsOutside` — a link references a
    /// nonterminal of another node.
    LinkPointsOutside(Nd, Nt, Nt),
    /// `ContextFreeCtorNotLoop` — the links of a node do not form a
    /// single cycle covering all of its nonterminals.
    NotALoop(Nd),
}

impl<Nt, Pr, Nd> fmt::Display for CfgError<Nt, Pr, Nd>
where
    Nt: fmt::Display,
    Pr: fmt::Display,
    Nd: fmt::Display,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CfgError::NtsNotUnique(nt) => {
                write!(f, "nonterminal `{nt}` appears under two nodes")
            }
            CfgError::ProdsNotUnique(nd, pr) => match pr {
                Some(pr) => write!(f, "production `{pr}` used twice in node `{nd}`"),
                None => write!(f, "duplicate link production in node `{nd}`"),
            },
            CfgError::NtNotFound(nt) => write!(f, "reference to unknown nonterminal `{nt}`"),
            CfgError::StartNotFound(nt) => write!(f, "start nonterminal `{nt}` not in grammar"),
            CfgError::NoNts(nd) => write!(f, "node `{nd}` has no nonterminals"),
            CfgError::NothingInSingleNt(nd, nt) => write!(
                f,
                "nonterminal `{nt}` is alone in node `{nd}` and must not have a link"
            ),
            CfgError::NoNothing(nd, nt) => write!(
                f,
                "nonterminal `{nt}` of multi-nonterminal node `{nd}` has no link"
            ),
            CfgError::LinkContainsInfo(nd, nt) => write!(
                f,
                "link of `{nt}` in node `{nd}` must not contain payload symbols"
            ),
            CfgError::NotExactlyOneNtInLink(nd, nt) => write!(
                f,
                "link of `{nt}` in node `{nd}` must contain exactly one nonterminal"
            ),
            CfgError::LinkPointsOutside(nd, nt, target) => write!(
                f,
                "link of `{nt}` in node `{nd}` points outside the node, to `{target}`"
            ),
            CfgError::NotALoop(nd) => write!(
                f,
                "links of node `{nd}` do not form a single cycle over its nonterminals"
            ),
        }
    }
}

impl<Nt, Pr, Nd> std::error::Error for CfgError<Nt, Pr, Nd>
where
    Nt: fmt::Display + fmt::Debug,
    Pr: fmt::Display + fmt::Debug,
    Nd: fmt::Display + fmt::Debug,
{
}

/// Outcome of [`Grammar::check_ambiguity`] — the last stage of
/// `contextFree`'s construction contract (`Lex.hs:378–386`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ambiguity<Ex, Pn> {
    /// `ContextFreeCtorEmptyLang` — `start` derives no terminal string
    /// at all (exact: [`Grammar::language_is_empty`], not "none within
    /// the bound").
    EmptyLang,
    /// `ContextFreeCtorAmbiguous` — this string parses to two or more
    /// distinct ASTs (the shortest witness found).
    Ambiguous(Vec<Tok<Ex, Pn>>),
    /// The search COMPLETED up to the limit and found nothing.
    /// Ambiguity is undecidable in general, so acquittal is only up to
    /// the bound — a longer string may still be ambiguous (and the
    /// language may have no string within the bound at all).
    SeemsUnambiguous,
    /// The work cap hit before the limit: every string of at most
    /// `reached` terminals was checked clean, longer ones were not
    /// looked at. Not an acquittal even up to the bound.
    Inconclusive { reached: usize },
}

/// [`Grammar::check_ambiguity`] construction errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AmbiguityError {
    /// `ContextFreeCtorWrongCount` — the limit must be at least 1.
    WrongCount,
}

impl fmt::Display for AmbiguityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AmbiguityError::WrongCount => write!(f, "ambiguity check limit must be ≥ 1"),
        }
    }
}

impl std::error::Error for AmbiguityError {}

/// Productions of one nonterminal: named productions and at most one
/// link (`None`) production.
pub(crate) type Prods<Ex, Pn, Nt, Pr> = BTreeMap<Option<Pr>, Vec<Sym<Ex, Pn, Nt>>>;
/// The nonterminals of one node.
pub(crate) type NodeNts<Ex, Pn, Nt, Pr> = BTreeMap<Nt, Prods<Ex, Pn, Nt, Pr>>;

/// A context-free grammar: `node → nonterminal → production → symbols`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grammar<Ex, Pn, Nt, Pr, Nd> {
    pub nodes: BTreeMap<Nd, NodeNts<Ex, Pn, Nt, Pr>>,
}

impl<Ex, Pn, Nt, Pr, Nd> Grammar<Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord,
    Pn: Ord,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Adds a production, rejecting duplicate nonterminal names across
    /// nodes and duplicate production names within a node.
    pub(crate) fn with_prod(
        mut self,
        node: Nd,
        nt: Nt,
        prod: Option<Pr>,
        syms: Vec<Sym<Ex, Pn, Nt>>,
    ) -> Result<Self, CfgError<Nt, Pr, Nd>> {
        for (other_node, nts) in &self.nodes {
            if nts.contains_key(&nt) && other_node != &node {
                return Err(CfgError::NtsNotUnique(nt));
            }
        }
        let nts = self.nodes.entry(node.clone()).or_default();
        if let Some(pr) = &prod {
            let taken = nts
                .values()
                .any(|prods| prods.contains_key(&Some(pr.clone())));
            if taken {
                return Err(CfgError::ProdsNotUnique(node, Some(pr.clone())));
            }
        }
        let prods = nts.entry(nt).or_default();
        if prods.contains_key(&prod) {
            return Err(CfgError::ProdsNotUnique(node, prod));
        }
        prods.insert(prod, syms);
        Ok(self)
    }

    /// Builds a grammar from `(node, nonterminal, production, symbols)`
    /// rows.
    pub fn from_prods(
        rows: impl IntoIterator<Item = (Nd, Nt, Option<Pr>, Vec<Sym<Ex, Pn, Nt>>)>,
    ) -> Result<Self, CfgError<Nt, Pr, Nd>> {
        let mut grammar = Grammar {
            nodes: BTreeMap::new(),
        };
        for (node, nt, prod, syms) in rows {
            grammar = grammar.with_prod(node, nt, prod, syms)?;
        }
        Ok(grammar)
    }

    /// All nonterminal names, across nodes.
    pub(crate) fn all_nts(&self) -> BTreeSet<&Nt> {
        self.nodes.values().flat_map(|nts| nts.keys()).collect()
    }

    /// Runs all validation checks, in the same order as `Lex.hs`, so the
    /// first error reported matches.
    pub fn validate(&self, start: &Nt) -> Result<(), CfgError<Nt, Pr, Nd>> {
        // 1. Nonterminal names are globally unique across nodes.
        let mut nt_uses: BTreeMap<&Nt, usize> = BTreeMap::new();
        for nts in self.nodes.values() {
            for nt in nts.keys() {
                *nt_uses.entry(nt).or_default() += 1;
            }
        }
        if let Some((nt, _)) = nt_uses.iter().find(|(_, uses)| **uses > 1) {
            return Err(CfgError::NtsNotUnique((*nt).clone()));
        }

        // 2. Production names are unique within a node.
        for (node, nts) in &self.nodes {
            let mut seen: BTreeSet<&Pr> = BTreeSet::new();
            for pr in nts.values().flat_map(|prods| prods.keys().flatten()) {
                if !seen.insert(pr) {
                    return Err(CfgError::ProdsNotUnique(node.clone(), Some(pr.clone())));
                }
            }
        }

        // 3. Every NonTerm reference exists; start exists.
        let all_nts = self.all_nts();
        for prods_of_nt in self.nodes.values().flat_map(|nts| nts.values()) {
            for syms in prods_of_nt.values() {
                for sym in syms {
                    if let Sym::NonTerm(nt) = sym {
                        if !all_nts.contains(nt) {
                            return Err(CfgError::NtNotFound(nt.clone()));
                        }
                    }
                }
            }
        }
        if !all_nts.contains(start) {
            return Err(CfgError::StartNotFound(start.clone()));
        }

        // 4. Node structure: links exist where needed and form one cycle.
        for (node, nts) in &self.nodes {
            match nts.len() {
                0 => return Err(CfgError::NoNts(node.clone())),
                1 => {
                    let (nt, prods) = nts.iter().next().expect("len == 1");
                    if prods.contains_key(&None) {
                        return Err(CfgError::NothingInSingleNt(
                            node.clone(),
                            nt.clone(),
                        ));
                    }
                }
                _ => {
                    let mut links: BTreeMap<&Nt, &Nt> = BTreeMap::new();
                    for (nt, prods) in nts {
                        let Some(link) = prods.get(&None) else {
                            return Err(CfgError::NoNothing(node.clone(), nt.clone()));
                        };
                        if link.iter().any(|s| matches!(s, Sym::Payload(_))) {
                            return Err(CfgError::LinkContainsInfo(node.clone(), nt.clone()));
                        }
                        let mut referenced = link.iter().filter_map(|s| match s {
                            Sym::NonTerm(nt) => Some(nt),
                            _ => None,
                        });
                        let Some(target) = referenced.next() else {
                            return Err(CfgError::NotExactlyOneNtInLink(
                                node.clone(),
                                nt.clone(),
                            ));
                        };
                        if referenced.next().is_some() {
                            return Err(CfgError::NotExactlyOneNtInLink(
                                node.clone(),
                                nt.clone(),
                            ));
                        }
                        if !nts.contains_key(target) {
                            return Err(CfgError::LinkPointsOutside(
                                node.clone(),
                                nt.clone(),
                                target.clone(),
                            ));
                        }
                        links.insert(nt, target);
                    }
                    // `checkPermutation` in `Lex.hs`: injective, and a
                    // single cycle from the first nonterminal covers all.
                    let mut targets: BTreeSet<&Nt> = BTreeSet::new();
                    if links.values().any(|t| !targets.insert(*t)) {
                        return Err(CfgError::NotALoop(node.clone()));
                    }
                    let first = *links.keys().next().expect("node has ≥2 nts");
                    let mut remaining: BTreeSet<&Nt> = links.keys().copied().collect();
                    let mut current = first;
                    while remaining.remove(current) {
                        current = links[current];
                    }
                    if !remaining.is_empty() {
                        return Err(CfgError::NotALoop(node.clone()));
                    }
                }
            }
        }

        Ok(())
    }

    /// The grammar from `start`, validated: what the LR(1) construction
    /// takes, so that it never meets a name the grammar lacks.
    pub fn checked<'g>(&'g self, start: &'g Nt) -> Result<Checked<'g, Ex, Pn, Nt, Pr, Nd>, CfgError<Nt, Pr, Nd>> {
        self.validate(start)?;
        Ok(Checked { grammar: self, start })
    }
}

/// A grammar and its start that [`Grammar::validate`] passed: every
/// nonterminal named is one of the grammar's, and so is the start.
#[derive(Debug)]
pub struct Checked<'g, Ex, Pn, Nt, Pr, Nd> {
    grammar: &'g Grammar<Ex, Pn, Nt, Pr, Nd>,
    start: &'g Nt,
}

impl<'g, Ex, Pn, Nt, Pr, Nd> Checked<'g, Ex, Pn, Nt, Pr, Nd> {
    pub fn grammar(&self) -> &'g Grammar<Ex, Pn, Nt, Pr, Nd> {
        self.grammar
    }

    pub fn start(&self) -> &'g Nt {
        self.start
    }
}

/// Printing errors (`PrintError` in `Lex.hs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrintError<Nd, Nt, Pr> {
    /// `PNodeNotFound` — the AST mentions a node the grammar lacks.
    NodeNotFound(Nd),
    /// `PWrongNode` — the nonterminal does not belong to this node.
    WrongNode(Nt),
    /// `PBadPayload` — a terminal's payload converts to a different
    /// name than the production expects.
    BadPayload,
    /// `PNoPayload` — the production expects a terminal, the AST has a
    /// nonterminal (or nothing) there.
    NoPayload,
    /// `PNoNT` — the production expects a nonterminal child, the AST
    /// has a terminal (or nothing) there.
    NoNt,
    /// `PTooMany` — the AST has more children than the production has
    /// symbols.
    TooMany,
    /// `PNoProd` — the AST's production name is not a production of
    /// this node.
    NoProd(Nd, Pr),
    /// `PTerminal` — printing a bare terminal as the whole tree.
    Terminal,
}

impl<Nd, Nt, Pr> fmt::Display for PrintError<Nd, Nt, Pr>
where
    Nd: fmt::Display,
    Nt: fmt::Display,
    Pr: fmt::Display,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrintError::NodeNotFound(nd) => write!(f, "AST mentions unknown node `{nd}`"),
            PrintError::WrongNode(nt) => write!(f, "nonterminal `{nt}` not in this node"),
            PrintError::BadPayload => write!(f, "terminal payload has the wrong name"),
            PrintError::NoPayload => write!(f, "expected a terminal, found a nonterminal"),
            PrintError::NoNt => write!(f, "expected a nonterminal, found a terminal"),
            PrintError::TooMany => write!(f, "too many AST children for this production"),
            PrintError::NoProd(nd, pr) => {
                write!(f, "production `{pr}` is not a production of node `{nd}`")
            }
            PrintError::Terminal => write!(f, "cannot print a bare terminal as the tree"),
        }
    }
}

impl<Nd, Nt, Pr> std::error::Error for PrintError<Nd, Nt, Pr>
where
    Nd: fmt::Display + fmt::Debug,
    Nt: fmt::Display + fmt::Debug,
    Pr: fmt::Display + fmt::Debug,
{
}

impl<Ex, Pn, Nt, Pr, Nd> Grammar<Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + PartialEq,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Prints an AST back to tokens, starting at `start`.
    ///
    /// Precondition: `validate` passed for this grammar. The printer
    /// walks the node's link cycle to place each subtree at the
    /// nonterminal that can express it — emitting the link's literal
    /// tokens (the parentheses) only when needed, which is exactly
    /// minimal parenthesization.
    ///
    /// Inverse of parsing:
    /// `print(ast) = Ok(tokens)` ⟹ `ast` parses from `tokens`;
    /// if `ast` parses from `tokens`, `print(ast)` succeeds.
    ///
    /// Iterative (explicit worklist) — printing depth is bounded by the
    /// stack, not the AST's, so arbitrarily deep trees print fine.
    pub fn print<Pl: Clone>(
        &self,
        start: &Nt,
        convert: impl Fn(&Pl) -> Pn,
        ast: &Ast<Pl, Nd, Pr>,
    ) -> Result<Vec<Tok<Ex, Pl>>, PrintError<Nd, Nt, Pr>> {
        let Ast::NonTerminal { node, prod, children } = ast else {
            return Err(PrintError::Terminal);
        };
        let convert = &convert;
        let mut out = Vec::new();
        // The worklist: `At` resolves a subtree at a nonterminal (walking
        // the link cycle when needed); `Syms`/`Link` walk production
        // bodies. Pushing the remainder before the child keeps order.
        enum Frame<'x, Pl, Ex, Pn, Nt, Pr, Nd> {
            At {
                nt: &'x Nt,
                node: &'x Nd,
                prod: &'x Pr,
                asts: &'x [Ast<Pl, Nd, Pr>],
            },
            Syms {
                syms: &'x [Sym<Ex, Pn, Nt>],
                i: usize,
                ai: usize,
                asts: &'x [Ast<Pl, Nd, Pr>],
            },
            Link {
                syms: &'x [Sym<Ex, Pn, Nt>],
                i: usize,
                node: &'x Nd,
                prod: &'x Pr,
                asts: &'x [Ast<Pl, Nd, Pr>],
            },
        }
        let mut stack = vec![Frame::At {
            nt: start,
            node,
            prod,
            asts: children,
        }];
        'outer: while let Some(frame) = stack.pop() {
            match frame {
                Frame::At { nt, node, prod, asts } => {
                    let node_nts = self
                        .nodes
                        .get(node)
                        .ok_or_else(|| PrintError::NodeNotFound(node.clone()))?;
                    let prods = node_nts
                        .get(nt)
                        .ok_or_else(|| PrintError::WrongNode(nt.clone()))?;
                    let in_node = node_nts
                        .values()
                        .any(|ps| ps.contains_key(&Some(prod.clone())));
                    if !in_node {
                        return Err(PrintError::NoProd(node.clone(), prod.clone()));
                    }
                    if let Some(syms) = prods.get(&Some(prod.clone())) {
                        stack.push(Frame::Syms { syms, i: 0, ai: 0, asts });
                    } else if let Some(link) = prods.get(&None) {
                        // Transparent link: literals are emitted; the
                        // single nonterminal reference moves the *same*
                        // subtree to the next nonterminal of the cycle.
                        stack.push(Frame::Link {
                            syms: link,
                            i: 0,
                            node,
                            prod,
                            asts,
                        });
                    } else {
                        unreachable!("validated grammars always resolve the production here")
                    }
                }
                Frame::Syms { syms, mut i, mut ai, asts } => {
                    while i < syms.len() {
                        match &syms[i] {
                            Sym::Exact(ex) => {
                                out.push(Tok::Exact(ex.clone()));
                                i += 1;
                            }
                            Sym::Payload(pn) => match asts.get(ai) {
                                Some(Ast::Terminal(pl)) => {
                                    if convert(pl) != *pn {
                                        return Err(PrintError::BadPayload);
                                    }
                                    out.push(Tok::Payload(pl.clone()));
                                    i += 1;
                                    ai += 1;
                                }
                                _ => return Err(PrintError::NoPayload),
                            },
                            Sym::NonTerm(nt) => match asts.get(ai) {
                                Some(Ast::NonTerminal { node, prod, children }) => {
                                    let rest = Frame::Syms {
                                        syms,
                                        i: i + 1,
                                        ai: ai + 1,
                                        asts,
                                    };
                                    stack.push(rest);
                                    stack.push(Frame::At {
                                        nt,
                                        node,
                                        prod,
                                        asts: children,
                                    });
                                    continue 'outer;
                                }
                                _ => return Err(PrintError::NoNt),
                            },
                        }
                    }
                    if ai < asts.len() {
                        return Err(PrintError::TooMany);
                    }
                }
                Frame::Link { syms, mut i, node, prod, asts } => {
                    while i < syms.len() {
                        match &syms[i] {
                            Sym::Exact(ex) => {
                                out.push(Tok::Exact(ex.clone()));
                                i += 1;
                            }
                            Sym::Payload(_) => {
                                unreachable!("validated links carry no payload symbols")
                            }
                            Sym::NonTerm(next_nt) => {
                                let rest = Frame::Link {
                                    syms,
                                    i: i + 1,
                                    node,
                                    prod,
                                    asts,
                                };
                                stack.push(rest);
                                stack.push(Frame::At {
                                    nt: next_nt,
                                    node,
                                    prod,
                                    asts,
                                });
                                continue 'outer;
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

impl<Ex, Pn, Nt, Pr, Nd> Grammar<Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone + fmt::Debug,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Parses `tokens` starting from `start`, returning **all distinct**
    /// ASTs. Precondition: `validate` passed (unknown nonterminals panic).
    ///
    /// Multiple results mean the grammar is ambiguous on this input —
    /// ambiguity is surfaced, never hidden by ordering. An empty result
    /// means no parse. Named productions contribute
    /// `Ast::NonTerminal`s; link productions are *transparent*: they
    /// consume their literal tokens but contribute only their single
    /// child subtree (this is how `a + a * a` and `a + (a * a)` parse to
    /// the identical AST).
    ///
    /// Reference implementation: memoized span-forest over
    /// `(start, end, nonterminal)`. O(n³·|G|)-ish; a table-driven fast
    /// path can replace it behind this same signature later.
    ///
    /// The reversibility law, testable end to end:
    /// `ast ∈ parse(tokens)` ⟹ `print(ast) = Ok(tokens')` with
    /// `ast ∈ parse(tokens')`.
    pub fn parse<Pl: Clone + PartialEq>(
        &self,
        start: &Nt,
        convert: impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
    ) -> Vec<Ast<Pl, Nd, Pr>> {
        self.parse_up_to(start, convert, tokens, usize::MAX)
    }

    /// The first `limit` of [`Grammar::parse`]'s ASTs, in its order,
    /// found without making the rest: every forest under the walk keeps
    /// at most `limit` distinct trees, which are its first, so whether
    /// an input has two trees costs what two trees cost.
    pub fn parse_up_to<Pl: Clone + PartialEq>(
        &self,
        start: &Nt,
        convert: impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
        limit: usize,
    ) -> Vec<Ast<Pl, Nd, Pr>> {
        if limit == 0 {
            return Vec::new();
        }
        let mut walk = Walk { whole: BTreeMap::new(), cut: BTreeMap::new(), in_progress: BTreeMap::new(), limit };
        self.forest(&convert, tokens, 0, tokens.len(), start, &mut walk).0.to_vec()
    }

    /// Whether `start` derives any terminal string at all — the
    /// productivity fixed point (exact, no enumeration budget): a
    /// nonterminal is productive when some production of it has every
    /// symbol terminal or productive. The strict tier's empty-language
    /// gate: an LR-promotable grammar can still derive nothing
    /// (`s ::= 'a' s` — conflict-free, useless), and the original
    /// rejects that at construction.
    pub fn language_is_empty(&self, start: &Nt) -> bool {
        let mut productive = std::collections::BTreeSet::new();
        loop {
            let mut grew = false;
            'nt: for (_, nts) in self.nodes.iter() {
                for (nt, prods) in nts.iter() {
                    if productive.contains(nt) {
                        continue;
                    }
                    for syms in prods.values() {
                        if syms.iter().all(|s| match s {
                            Sym::Exact(_) | Sym::Payload(_) => true,
                            Sym::NonTerm(n) => productive.contains(n),
                        }) {
                            productive.insert(nt.clone());
                            grew = true;
                            continue 'nt;
                        }
                    }
                }
            }
            if !grew {
                break;
            }
        }
        !productive.contains(start)
    }

    /// Heuristically checks the language for non-emptiness and
    /// unambiguity — the `CheckCFGAmbiguity.checkAmbiguity` stage of
    /// `contextFree` (`Lex.hs:378–386`).
    ///
    /// Walks the language by increasing string length up to `count`
    /// terminals and parses each string, counting distinct ASTs. Each
    /// length is finished before the next starts, so the verdict is
    /// monotonic: a witness of length L is found for every limit ≥ L
    /// the work cap admits. Ambiguity is undecidable, so this is sound
    /// when it *finds* ambiguity, [`Ambiguity::SeemsUnambiguous`] when
    /// the walk completes clean, and [`Ambiguity::Inconclusive`] when
    /// the cap stops it first — running out of budget never looks like
    /// a clean result. For a proof rather than a search, see
    /// [`Grammar::certify`].
    ///
    /// Consistency guarantee: this reports ambiguity exactly where
    /// [`Grammar::parse`] would return two or more ASTs. One deliberate
    /// deviation from derivation-counting checkers: grammars with
    /// token-less cycles (`a → a a | ε`) are infinitely ambiguous as
    /// derivation trees, but `parse` computes the least fixed point and
    /// returns a finite AST set — this check mirrors that, rather than
    /// rejecting.
    pub fn check_ambiguity(
        &self,
        start: &Nt,
        count: usize,
    ) -> Result<Ambiguity<Ex, Pn>, AmbiguityError> {
        self.check_ambiguity_capped(start, count, SEARCH_WORK_CAP)
    }

    /// [`Grammar::check_ambiguity`] with an explicit work cap.
    pub(crate) fn check_ambiguity_capped(
        &self,
        start: &Nt,
        count: usize,
        cap: usize,
    ) -> Result<Ambiguity<Ex, Pn>, AmbiguityError> {
        if count == 0 {
            return Err(AmbiguityError::WrongCount);
        }
        if self.language_is_empty(start) {
            return Ok(Ambiguity::EmptyLang);
        }
        let rules: Vec<(&Nt, &[Sym<Ex, Pn, Nt>])> = self
            .nodes
            .values()
            .flat_map(|nts| nts.iter())
            .flat_map(|(nt, prods)| {
                prods.values().map(move |syms| (nt, syms.as_slice()))
            })
            .collect();
        let shortest = self.shortest_lengths(&rules);
        let mut walk = LanguageWalk {
            rules: &rules,
            shortest: &shortest,
            langs: BTreeMap::new(),
            work: 0,
            cap,
        };
        for len in 0..=count {
            if walk.extend_to(len).is_err() {
                return Ok(Ambiguity::Inconclusive {
                    reached: len.saturating_sub(1),
                });
            }
            let strings: Vec<Vec<Tok<Ex, Pn>>> = walk
                .langs
                .get(&(start, len))
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            for string in strings {
                // A parse is cubic in the string; charge for it, or a
                // cheap-to-enumerate language could run unbounded here.
                walk.work += (len + 1) * (len + 1);
                // Past an enclosing budget the answer is not taken.
                if walk.work > walk.cap || !crate::re::spend(0) {
                    return Ok(Ambiguity::Inconclusive {
                        reached: len.saturating_sub(1),
                    });
                }
                if self.parse_up_to::<Pn>(start, |x: &Pn| x.clone(), &string, 2).len() >= 2 {
                    return Ok(Ambiguity::Ambiguous(string));
                }
            }
        }
        Ok(Ambiguity::SeemsUnambiguous)
    }

    /// The length of each productive nonterminal's shortest string —
    /// the fixed point the walk prunes with (an absent nonterminal
    /// derives nothing).
    fn shortest_lengths<'g>(
        &self,
        rules: &[(&'g Nt, &'g [Sym<Ex, Pn, Nt>])],
    ) -> BTreeMap<&'g Nt, usize> {
        let mut shortest: BTreeMap<&'g Nt, usize> = BTreeMap::new();
        loop {
            let mut grew = false;
            for (nt, syms) in rules {
                let total = syms.iter().try_fold(0usize, |acc, sym| match sym {
                    Sym::NonTerm(n) => shortest.get(n).map(|l| acc + l),
                    _ => Some(acc + 1),
                });
                if let Some(total) = total
                    && shortest.get(nt).is_none_or(|l| total < *l)
                {
                    shortest.insert(nt, total);
                    grew = true;
                }
            }
            if !grew {
                return shortest;
            }
        }
    }

    /// All distinct ASTs of `nt` spanning `tokens[start..end]`, and the
    /// nonterminals in progress over the same span, other than `nt`, that
    /// a cut below it met.
    ///
    /// A derivation needing a key over the identical span while that key
    /// is in progress contributes nothing (a token-less cycle yields no
    /// tree). Such a cut makes a result depend on what is in progress
    /// above it: `L` over a span is cut short while `e` over the same
    /// span is in progress, and is whole once `e` is done. A key a cut
    /// can meet covers the same tokens as the cut, so it is over the
    /// same span as every key between them: a result depends at most on
    /// which nonterminals are in progress over its own span. One that met
    /// no cut is kept for any; one that did is kept for that set.
    fn forest<Pl: Clone + PartialEq>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
        start: usize,
        end: usize,
        nt: &Nt,
        walk: &mut Walk<Pl, Nd, Pr, Nt>,
    ) -> (Rc<[Ast<Pl, Nd, Pr>]>, BTreeSet<Nt>) {
        let key = (start, end, nt.clone());
        if let Some(done) = walk.whole.get(&key) {
            return (done.clone(), BTreeSet::new());
        }
        let above = walk.in_progress.entry((start, end)).or_default();
        if above.contains(nt) {
            return (Rc::from([]), BTreeSet::from([nt.clone()]));
        }
        let context: Vec<Nt> = above.iter().cloned().collect();
        let keyed = (key, context);
        if let Some(done) = walk.cut.get(&keyed) {
            return done.clone();
        }
        above.insert(nt.clone());
        let mut met = BTreeSet::new();

        let (node, prods) = self.node_and_prods_of(nt);
        let mut results: Vec<Ast<Pl, Nd, Pr>> = Vec::new();
        for (prod, syms) in prods {
            let mut children = Vec::new();
            let mut at = Seq { tokens, start, end, node, prod: prod.as_ref(), children: &mut children, out: &mut results, met: &mut met };
            if self.match_seq(convert, syms, start, &mut at, walk) {
                break;
            }
        }

        if let Some(above) = walk.in_progress.get_mut(&(start, end)) {
            above.remove(nt);
        }
        met.remove(nt);
        let results: Rc<[Ast<Pl, Nd, Pr>]> = results.into();
        if met.is_empty() {
            walk.whole.insert(keyed.0, results.clone());
        } else {
            walk.cut.insert(keyed, (results.clone(), met.clone()));
        }
        (results, met)
    }

    /// Matches a production's symbols from `pos`, collecting AST children
    /// (`Payload` and `NonTerm` contribute; `Exact` does not). A match
    /// of the whole span is the production's tree, kept where it is new;
    /// `true` once the walk's limit of trees is kept.
    fn match_seq<Pl: Clone + PartialEq>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        syms: &[Sym<Ex, Pn, Nt>],
        pos: usize,
        at: &mut Seq<'_, Ex, Pl, Nd, Pr, Nt>,
        walk: &mut Walk<Pl, Nd, Pr, Nt>,
    ) -> bool {
        match syms.split_first() {
            None if pos == at.end => {
                let tree = match at.prod {
                    Some(prod) => Ast::NonTerminal { node: at.node.clone(), prod: prod.clone(), children: at.children.clone() },
                    // Transparent link: exactly one child by validation.
                    None => at.children.last().expect("validated links have exactly one nonterminal").clone(),
                };
                if !at.out.contains(&tree) {
                    at.out.push(tree);
                }
                at.out.len() >= walk.limit
            }
            None => false,
            Some((Sym::Exact(ex), rest)) => {
                pos < at.end
                    && matches!(&at.tokens[pos], Tok::Exact(t) if t == ex)
                    && self.match_seq(convert, rest, pos + 1, at, walk)
            }
            Some((Sym::Payload(pn), rest)) => {
                if pos < at.end
                    && let Tok::Payload(pl) = &at.tokens[pos]
                    && convert(pl) == *pn
                {
                    at.children.push(Ast::Terminal(pl.clone()));
                    let enough = self.match_seq(convert, rest, pos + 1, at, walk);
                    at.children.pop();
                    return enough;
                }
                false
            }
            Some((Sym::NonTerm(nt), rest)) => {
                for sub_end in pos..=at.end {
                    let (sub, met) = self.forest(convert, at.tokens, pos, sub_end, nt, walk);
                    if (pos, sub_end) == (at.start, at.end) {
                        at.met.extend(met);
                    }
                    for ast in sub.iter() {
                        at.children.push(ast.clone());
                        let enough = self.match_seq(convert, rest, sub_end, at, walk);
                        at.children.pop();
                        if enough {
                            return true;
                        }
                    }
                }
                false
            }
        }
    }
}

impl<Ex, Pn, Nt, Pr, Nd> Grammar<Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord,
    Pn: Ord,
    Nt: Ord,
    Pr: Ord,
    Nd: Ord,
{
    /// The node containing `nt`, and its productions.
    pub(crate) fn node_and_prods_of(&self, nt: &Nt) -> (&Nd, &Prods<Ex, Pn, Nt, Pr>) {
        self.nodes
            .iter()
            .find_map(|(nd, nts)| nts.get(nt).map(|prods| (nd, prods)))
            .expect("nonterminal not in grammar (validate first)")
    }
}

/// A span-forest parse under way: the forests that met no cut, by
/// span and nonterminal; those that met one, by those and the
/// nonterminals in progress over the span when they were made, with the
/// cuts they met; and the nonterminals in progress, by span.
#[allow(clippy::type_complexity)]
struct Walk<Pl, Nd, Pr, Nt> {
    whole: BTreeMap<(usize, usize, Nt), Rc<[Ast<Pl, Nd, Pr>]>>,
    cut: BTreeMap<((usize, usize, Nt), Vec<Nt>), (Rc<[Ast<Pl, Nd, Pr>]>, BTreeSet<Nt>)>,
    in_progress: BTreeMap<(usize, usize), BTreeSet<Nt>>,
    /// The most trees a forest keeps.
    limit: usize,
}

/// One production being matched over `tokens[start..end]`: its node
/// and key, the children so far, the nonterminal's trees found, and the
/// cuts met over the whole span.
struct Seq<'a, Ex, Pl, Nd, Pr, Nt> {
    tokens: &'a [Tok<Ex, Pl>],
    start: usize,
    end: usize,
    node: &'a Nd,
    prod: Option<&'a Pr>,
    children: &'a mut Vec<Ast<Pl, Nd, Pr>>,
    out: &'a mut Vec<Ast<Pl, Nd, Pr>>,
    met: &'a mut BTreeSet<Nt>,
}
/// The default work cap of [`Grammar::check_ambiguity`]: one unit per
/// string generated (duplicates included), `(len + 1)²` per parse.
const SEARCH_WORK_CAP: usize = 2_000_000;

/// The cap ran out mid-walk.
struct CapHit;

/// Each nonterminal's language, one exact length at a time. A string of
/// length L is built only from parts of length ≤ L, so finishing L
/// needs the shorter sets plus a fixed point over L itself (a unit or
/// nullable-context production feeds one nonterminal's length-L strings
/// into another's). Sets, not lists, so token-less cycles terminate.
struct LanguageWalk<'g, Ex, Pn, Nt> {
    rules: &'g [(&'g Nt, &'g [Sym<Ex, Pn, Nt>])],
    shortest: &'g BTreeMap<&'g Nt, usize>,
    langs: BTreeMap<(&'g Nt, usize), BTreeSet<Vec<Tok<Ex, Pn>>>>,
    work: usize,
    cap: usize,
}

impl<'g, Ex, Pn, Nt> LanguageWalk<'g, Ex, Pn, Nt>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord,
{
    fn extend_to(&mut self, len: usize) -> Result<(), CapHit> {
        loop {
            let mut grew = false;
            for (nt, syms) in self.rules {
                let mut out = Vec::new();
                self.spell(syms, len, &mut Vec::new(), &mut out)?;
                for string in out {
                    grew |= self.langs.entry((*nt, len)).or_default().insert(string);
                }
            }
            if !grew {
                return Ok(());
            }
        }
    }

    /// Every spelling of `syms` of exactly `left` more terminals, each
    /// appended to `prefix`.
    fn spell(
        &mut self,
        syms: &[Sym<Ex, Pn, Nt>],
        left: usize,
        prefix: &mut Vec<Tok<Ex, Pn>>,
        out: &mut Vec<Vec<Tok<Ex, Pn>>>,
    ) -> Result<(), CapHit> {
        let Some((sym, rest)) = syms.split_first() else {
            if left == 0 {
                self.work += 1;
                if self.work > self.cap {
                    return Err(CapHit);
                }
                out.push(prefix.clone());
            }
            return Ok(());
        };
        let Some(rest_min) = self.min_of(rest) else {
            return Ok(());
        };
        match sym {
            Sym::Exact(_) | Sym::Payload(_) => {
                if left < 1 + rest_min {
                    return Ok(());
                }
                prefix.push(match sym {
                    Sym::Exact(e) => Tok::Exact(e.clone()),
                    Sym::Payload(p) => Tok::Payload(p.clone()),
                    Sym::NonTerm(_) => unreachable!("matched a terminal"),
                });
                let done = self.spell(rest, left - 1, prefix, out);
                prefix.pop();
                done
            }
            Sym::NonTerm(n) => {
                let Some(&own_min) = self.shortest.get(n) else {
                    return Ok(());
                };
                let Some(most) = left.checked_sub(rest_min) else {
                    return Ok(());
                };
                for part in own_min..=most {
                    let parts: Vec<Vec<Tok<Ex, Pn>>> = self
                        .langs
                        .get(&(n, part))
                        .map(|set| set.iter().cloned().collect())
                        .unwrap_or_default();
                    for spelled in parts {
                        let mark = prefix.len();
                        prefix.extend(spelled);
                        let done = self.spell(rest, left - part, prefix, out);
                        prefix.truncate(mark);
                        done?;
                    }
                }
                Ok(())
            }
        }
    }

    /// The shortest spelling of `syms`, `None` if some symbol derives
    /// nothing.
    fn min_of(&self, syms: &[Sym<Ex, Pn, Nt>]) -> Option<usize> {
        syms.iter().try_fold(0usize, |acc, sym| match sym {
            Sym::NonTerm(n) => self.shortest.get(n).map(|l| acc + l),
            _ => Some(acc + 1),
        })
    }
}

enum ParserEngine<Ex, Pn, Pr, Nd> {
    Lr(crate::lr::Lr<Ex, Pn, Pr, Nd>),
    Forest,
}

/// A parser compiled once from a validated grammar — the parser half of
/// `contextFree`'s return value (parse many inputs, print many ASTs,
/// without re-running grammar analysis).
///
/// Attempts **LR(1) promotion**: if the grammar is conflict-free under
/// canonical LR(1), parsing is a table-driven O(n) loop; otherwise the
/// span-forest engine is used. Both engines return identical results —
/// promotion only succeeds on grammars where every parse is unique, so
/// the compiled parser never changes observable behavior, only speed.
pub struct Parser<'a, Ex, Pn, Nt, Pr, Nd> {
    grammar: &'a Grammar<Ex, Pn, Nt, Pr, Nd>,
    start: Nt,
    engine: ParserEngine<Ex, Pn, Pr, Nd>,
}

impl<Ex, Pn, Nt, Pr, Nd> Grammar<Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Validates and compiles: run this once, then parse many inputs
    /// with the returned [`Parser`].
    pub fn compile(
        &self,
        start: &Nt,
    ) -> Result<Parser<'_, Ex, Pn, Nt, Pr, Nd>, CfgError<Nt, Pr, Nd>> {
        let checked = self.checked(start)?;
        let engine = match crate::lr::Lr::try_compile(&checked) {
            Some(lr) => ParserEngine::Lr(lr),
            None => ParserEngine::Forest,
        };
        Ok(Parser {
            grammar: self,
            start: start.clone(),
            engine,
        })
    }
}

impl<Ex, Pn, Nt, Pr, Nd> Parser<'_, Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone + fmt::Debug,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Whether LR(1) promotion succeeded (diagnostics; results are
    /// engine-independent either way).
    pub fn uses_lr(&self) -> bool {
        matches!(self.engine, ParserEngine::Lr(_))
    }

    /// Parses `tokens` from the compiled start symbol — same results as
    /// [`Grammar::parse`]. The LR engine's failures carry position and
    /// expected terminals internally; this surface keeps the
    /// forest-compatible `Vec` (empty = no parse) — use
    /// [`Grammar::compile`] + [`crate::lr::Lr::parse`] for the errors.
    pub fn parse<Pl: Clone + PartialEq>(
        &self,
        convert: impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
    ) -> Vec<Ast<Pl, Nd, Pr>> {
        match &self.engine {
            ParserEngine::Lr(lr) => lr.parse(&convert, tokens).into_iter().collect(),
            ParserEngine::Forest => self.grammar.parse(&self.start, convert, tokens),
        }
    }

    /// Prints an AST — same results as [`Grammar::print`].
    pub fn print<Pl: Clone>(
        &self,
        convert: impl Fn(&Pl) -> Pn,
        ast: &Ast<Pl, Nd, Pr>,
    ) -> Result<Vec<Tok<Ex, Pl>>, PrintError<Nd, Nt, Pr>> {
        self.grammar.print(&self.start, convert, ast)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;
    type E = CfgError<&'static str, &'static str, &'static str>;

    fn e(x: &'static str) -> Sym<&'static str, &'static str, &'static str> {
        Sym::Exact(x)
    }
    fn p(x: &'static str) -> Sym<&'static str, &'static str, &'static str> {
        Sym::Payload(x)
    }
    fn n(x: &'static str) -> Sym<&'static str, &'static str, &'static str> {
        Sym::NonTerm(x)
    }

    /// The doc example from `Lex.hs:462–475`.
    fn expr_grammar() -> G {
        G::from_prods([
            ("expr", "term", Some("id"), vec![p("id")]),
            ("expr", "term", None, vec![e("("), n("expr"), e(")")]),
            ("expr", "product", None, vec![n("term")]),
            ("expr", "product", Some("times"), vec![n("product"), e("*"), n("term")]),
            ("expr", "expr", None, vec![n("product")]),
            ("expr", "expr", Some("plus"), vec![n("expr"), e("+"), n("product")]),
        ])
        .unwrap()
    }

    #[test]
    fn doc_grammar_validates() {
        assert_eq!(expr_grammar().validate(&"expr"), Ok(()));
    }

    /// The two grammars `Main.hs` builds out of `o.test`.
    #[test]
    fn o_test_grammars_validate() {
        let x = G::from_prods([
            ("X", "X", Some("0"), vec![e("x")]),
            ("X", "X", Some("1"), vec![n("X"), e("'")]),
        ])
        .unwrap();
        assert_eq!(x.validate(&"X"), Ok(()));

        let a = G::from_prods([
            ("A", "A1", Some("0"), vec![n("X")]),
            ("A", "A1", None, vec![e("("), n("A0"), e(")")]),
            ("A", "A0", None, vec![n("A1")]),
            ("A", "A0", Some("1"), vec![n("A1"), e("->"), n("A0")]),
        ])
        .unwrap();
        // Referenced `X` must exist for validation to pass.
        let a = a
            .with_prod("X", "X", Some("0"), vec![e("x")])
            .unwrap()
            .with_prod("X", "X", Some("1"), vec![n("X"), e("'")])
            .unwrap();
        assert_eq!(a.validate(&"A0"), Ok(()));
    }

    #[test]
    fn duplicate_nt_across_nodes_rejected() {
        let err = expr_grammar()
            .with_prod("other", "term", Some("x"), vec![e("t")])
            .unwrap_err();
        assert_eq!(err, E::NtsNotUnique("term"));
    }

    #[test]
    fn duplicate_prod_in_node_rejected() {
        let err = expr_grammar()
            .with_prod("expr", "product", Some("id"), vec![n("term")])
            .unwrap_err();
        assert_eq!(err, E::ProdsNotUnique("expr", Some("id")));

        // Same (nt, production) key twice is also a duplicate.
        let err = G::from_prods([
            ("expr", "term", Some("id"), vec![p("id")]),
            ("expr", "term", Some("id"), vec![p("id"), p("id")]),
        ])
        .unwrap_err();
        assert_eq!(err, E::ProdsNotUnique("expr", Some("id")));
    }

    #[test]
    fn dangling_nt_reference_rejected() {
        let err = G::from_prods([
            ("expr", "expr", Some("id"), vec![n("missing")]),
        ])
        .unwrap()
        .validate(&"expr")
        .unwrap_err();
        assert_eq!(err, E::NtNotFound("missing"));
    }

    #[test]
    fn missing_start_rejected() {
        let err = expr_grammar().validate(&"nope").unwrap_err();
        assert_eq!(err, E::StartNotFound("nope"));
    }

    #[test]
    fn empty_node_rejected() {
        let mut g = expr_grammar();
        g.nodes.insert("hollow", BTreeMap::new());
        let err = g.validate(&"expr").unwrap_err();
        assert_eq!(err, E::NoNts("hollow"));
    }

    #[test]
    fn link_in_single_nt_node_rejected() {
        let err = G::from_prods([
            ("solo", "s", Some("a"), vec![e("a")]),
            ("solo", "s", None, vec![n("s")]),
        ])
        .unwrap()
        .validate(&"s")
        .unwrap_err();
        assert_eq!(err, E::NothingInSingleNt("solo", "s"));
    }

    #[test]
    fn missing_link_in_multi_nt_node_rejected() {
        let mut g = expr_grammar();
        // Rename term's link to a named production — now nothing links.
        let prods = g.nodes.get_mut("expr").unwrap().get_mut("term").unwrap();
        let link = prods.remove(&None).unwrap();
        prods.insert(Some("wrap"), link);
        let err = g.validate(&"expr").unwrap_err();
        assert_eq!(err, E::NoNothing("expr", "term"));
    }

    #[test]
    fn link_with_payload_rejected() {
        let err = G::from_prods([
            ("nd", "a", None, vec![e("("), p("x"), n("b"), e(")")]),
            ("nd", "b", None, vec![n("a")]),
            ("nd", "a", Some("leaf"), vec![e("a")]),
            ("nd", "b", Some("leafb"), vec![e("b")]),
        ])
        .unwrap()
        .validate(&"a")
        .unwrap_err();
        assert_eq!(err, E::LinkContainsInfo("nd", "a"));
    }

    #[test]
    fn link_with_wrong_nt_count_rejected() {
        // Two nonterminals in a link.
        let err = G::from_prods([
            ("nd", "a", None, vec![n("b"), n("b")]),
            ("nd", "b", None, vec![n("a")]),
            ("nd", "a", Some("leaf"), vec![e("a")]),
            ("nd", "b", Some("leafb"), vec![e("b")]),
        ])
        .unwrap()
        .validate(&"a")
        .unwrap_err();
        assert_eq!(err, E::NotExactlyOneNtInLink("nd", "a"));

        // Zero nonterminals in a link.
        let err = G::from_prods([
            ("nd", "a", None, vec![e("x")]),
            ("nd", "b", None, vec![n("a")]),
            ("nd", "a", Some("leaf"), vec![e("a")]),
            ("nd", "b", Some("leafb"), vec![e("b")]),
        ])
        .unwrap()
        .validate(&"a")
        .unwrap_err();
        assert_eq!(err, E::NotExactlyOneNtInLink("nd", "a"));
    }

    #[test]
    fn link_pointing_outside_rejected() {
        let err = G::from_prods([
            ("nd", "a", None, vec![n("outside")]),
            ("nd", "b", None, vec![n("a")]),
            ("nd", "a", Some("leaf"), vec![e("a")]),
            ("nd", "b", Some("leafb"), vec![e("b")]),
            ("nd2", "outside", Some("leaf"), vec![e("o")]),
        ])
        .unwrap()
        .validate(&"a")
        .unwrap_err();
        assert_eq!(err, E::LinkPointsOutside("nd", "a", "outside"));
    }

    #[test]
    fn links_must_form_single_cycle() {
        // A 2-cycle plus a self-loop is injective but not one cycle.
        let err = G::from_prods([
            ("nd", "a", None, vec![n("b")]),
            ("nd", "b", None, vec![n("a")]),
            ("nd", "c", None, vec![n("c")]),
            ("nd", "a", Some("leafa"), vec![e("a")]),
            ("nd", "b", Some("leafb"), vec![e("b")]),
            ("nd", "c", Some("leafc"), vec![e("c")]),
        ])
        .unwrap()
        .validate(&"a")
        .unwrap_err();
        assert_eq!(err, E::NotALoop("nd"));

        // A chain (not injective) is not a cycle either.
        let err = G::from_prods([
            ("nd", "a", None, vec![n("b")]),
            ("nd", "b", None, vec![n("c")]),
            ("nd", "c", None, vec![n("b")]),
            ("nd", "a", Some("leafa"), vec![e("a")]),
            ("nd", "b", Some("leafb"), vec![e("b")]),
            ("nd", "c", Some("leafc"), vec![e("c")]),
        ])
        .unwrap()
        .validate(&"a")
        .unwrap_err();
        assert_eq!(err, E::NotALoop("nd"));
    }

    // -----------------------------------------------------------------
    // Printer (Lex.hs 484–504)

    type A = Ast<&'static str, &'static str, &'static str>;
    type PE = PrintError<&'static str, &'static str, &'static str>;
    type T = Tok<&'static str, &'static str>;

    fn term(x: &'static str) -> A {
        Ast::Terminal(x)
    }
    fn nd(node: &'static str, prod: &'static str, children: Vec<A>) -> A {
        Ast::NonTerminal { node, prod, children }
    }
    fn id(x: &'static str) -> A {
        nd("expr", "id", vec![term(x)])
    }
    fn toks2(items: &[T]) -> Vec<T> {
        items.to_vec()
    }

    #[test]
    fn print_flat() {
        // `a + a * a` needs no parentheses.
        let g = expr_grammar();
        let ast = nd("expr", "plus", vec![
            id("a"),
            nd("expr", "times", vec![id("a"), id("a")]),
        ]);
        assert_eq!(
            g.print(&"expr", |_: &&'static str| "id", &ast).unwrap(),
            toks2(&[
                T::Payload("a"), T::Exact("+"),
                T::Payload("a"), T::Exact("*"), T::Payload("a"),
            ])
        );
    }

    #[test]
    fn print_minimal_parens() {
        // `(a + a) * a`: a `plus` sits where only a `term` is allowed, so
        // the printer follows term's link `( expr )` — parens appear
        // exactly when the precedence layering demands them.
        let g = expr_grammar();
        let ast = nd("expr", "times", vec![
            nd("expr", "plus", vec![id("a"), id("a")]),
            id("a"),
        ]);
        assert_eq!(
            g.print(&"expr", |_: &&'static str| "id", &ast).unwrap(),
            toks2(&[
                T::Exact("("), T::Payload("a"), T::Exact("+"), T::Payload("a"), T::Exact(")"),
                T::Exact("*"), T::Payload("a"),
            ])
        );
    }

    #[test]
    fn print_error_cases() {
        let g = expr_grammar();
        let conv = |_: &&'static str| "id";

        assert_eq!(g.print(&"expr", conv, &term("a")), Err(PE::Terminal));
        assert_eq!(
            g.print(&"expr", conv, &nd("ghost", "id", vec![term("a")])),
            Err(PE::NodeNotFound("ghost"))
        );
        assert_eq!(
            g.print(&"expr", conv, &nd("expr", "nope", vec![term("a")])),
            Err(PE::NoProd("expr", "nope"))
        );
        // Two children for a production with one payload symbol.
        assert_eq!(
            g.print(&"expr", conv, &nd("expr", "id", vec![term("a"), term("a")])),
            Err(PE::TooMany)
        );
        // Nonterminal child where a payload symbol expects a terminal.
        assert_eq!(
            g.print(&"expr", conv, &nd("expr", "id", vec![id("a")])),
            Err(PE::NoPayload)
        );
        // Terminal child where a nonterminal is expected (`plus` = N expr …).
        assert_eq!(
            g.print(&"expr", conv, &nd("expr", "plus", vec![term("a"), id("a")])),
            Err(PE::NoNt)
        );
    }

    // -----------------------------------------------------------------
    // Parser (Lex.hs 478–491)

    fn parse_toks(items: &[T]) -> Vec<T> {
        items.to_vec()
    }
    fn pe(x: &'static str) -> T {
        T::Payload(x)
    }
    fn ex(x: &'static str) -> T {
        T::Exact(x)
    }

    fn plus_tree() -> A {
        // a + a * a
        nd("expr", "plus", vec![
            id("a"),
            nd("expr", "times", vec![id("a"), id("a")]),
        ])
    }

    #[test]
    fn parse_precedence() {
        let g = expr_grammar();
        let conv = |_: &&'static str| "id";
        assert_eq!(
            g.parse(&"expr", conv, &parse_toks(&[
                pe("a"), ex("+"), pe("a"), ex("*"), pe("a"),
            ])),
            vec![plus_tree()],
        );
    }

    #[test]
    fn parse_parens_collapse() {
        // Parenthesized input yields the *identical* AST — links are
        // transparent.
        let g = expr_grammar();
        let conv = |_: &&'static str| "id";
        assert_eq!(
            g.parse(&"expr", conv, &parse_toks(&[
                pe("a"), ex("+"), ex("("), pe("a"), ex("*"), pe("a"), ex(")"),
            ])),
            vec![plus_tree()],
        );
    }

    #[test]
    fn parse_incomplete_is_empty() {
        let g = expr_grammar();
        let conv = |_: &&'static str| "id";
        assert_eq!(
            g.parse(&"expr", conv, &parse_toks(&[
                pe("a"), ex("+"), ex("("), pe("a"), ex("*"), pe("a"),
            ])),
            Vec::<A>::new(),
        );
    }

    #[test]
    fn parse_o_test_arrow_grammar() {
        // The `o.test` inner language: `X -> X` is a right-associated
        // arrow with payload variables of node X.
        let g = G::from_prods([
            ("X", "X", Some("0"), vec![p("X")]),
            ("X", "X", Some("1"), vec![n("X"), e("'")]),
            ("A", "A1", Some("0"), vec![n("X")]),
            ("A", "A1", None, vec![e("("), n("A0"), e(")")]),
            ("A", "A0", None, vec![n("A1")]),
            ("A", "A0", Some("1"), vec![n("A1"), e("->"), n("A0")]),
        ])
        .unwrap();
        assert_eq!(g.validate(&"A0"), Ok(()));

        let x_leaf = || nd("X", "0", vec![term("X")]);
        // The trailing X, parsed at A0, routes through A0's link into
        // A1's production `0` — links are transparent, so both children
        // are A/0 nodes.
        let expected = nd("A", "1", vec![
            nd("A", "0", vec![x_leaf()]),
            nd("A", "0", vec![x_leaf()]),
        ]);
        assert_eq!(
            g.parse(&"A0", |x: &&'static str| *x, &parse_toks(&[
                pe("X"), ex("->"), pe("X"),
            ])),
            vec![expected],
        );

        // Parentheses route through A1's link and still collapse.
        let parenthesized = nd("A", "1", vec![
            nd("A", "0", vec![x_leaf()]),
            nd("A", "1", vec![
                nd("A", "0", vec![x_leaf()]),
                nd("A", "0", vec![x_leaf()]),
            ]),
        ]);
        assert_eq!(
            g.parse(&"A0", |x: &&'static str| *x, &parse_toks(&[
                pe("X"), ex("->"), ex("("), pe("X"), ex("->"), pe("X"), ex(")"),
            ])),
            vec![parenthesized],
        );
    }

    #[test]
    fn ambiguity_is_surfaced_not_hidden() {
        // Two named productions with identical symbols: both parse.
        let g = G::from_prods([
            ("e", "e", Some("x"), vec![e("x")]),
            ("e", "e", Some("y"), vec![e("x")]),
        ])
        .unwrap();
        assert_eq!(g.validate(&"e"), Ok(()));
        let results = g.parse(&"e", |_: &&'static str| "x", &parse_toks(&[ex("x")]));
        assert_eq!(results.len(), 2);
        assert!(results.contains(&nd("e", "x", vec![])));
        assert!(results.contains(&nd("e", "y", vec![])));
    }

    #[test]
    fn empty_production_parses_empty_input() {
        let g = G::from_prods([
            ("e", "e", Some("empty"), vec![]),
            ("e", "e", Some("one"), vec![e("x")]),
        ])
        .unwrap();
        assert_eq!(g.validate(&"e"), Ok(()));
        assert_eq!(
            g.parse(&"e", |_: &&'static str| "x", &[]),
            vec![nd("e", "empty", vec![])],
        );
    }

    /// A tree as deep as a long input is dropped on a small stack.
    #[test]
    fn a_deep_tree_drops_without_recursion() {
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(|| {
                let mut tree: Ast<u8, u8, u8> = Ast::Terminal(0);
                for _ in 0..1_000_000 {
                    tree = Ast::NonTerminal { node: 0, prod: 0, children: vec![tree, Ast::Terminal(1)] };
                }
                drop(tree);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// `L` over `N*N` is first met while `e` over the same span is in
    /// progress, so a cut shortens it there; that shortened result must
    /// not stand for `L` over `N*N` where `e` is done.
    #[test]
    fn a_result_cut_by_an_ancestor_is_not_memoized() {
        let g = G::from_prods([
            ("e", "e", Some("add"), vec![n("e"), e("+"), n("L")]),
            ("e", "e", Some("$up"), vec![n("L")]),
            ("L", "L", Some("mul"), vec![n("e"), e("*"), n("e")]),
            ("L", "L", Some("num"), vec![p("Num")]),
        ])
        .unwrap();
        let toks = |s: &[&'static str]| -> Vec<Tok<&'static str, &'static str>> {
            s.iter().map(|&t| if t == "N" { Tok::Payload("Num") } else { Tok::Exact(t) }).collect()
        };
        let parse = |s: &[&'static str]| g.parse(&"e", |x: &&'static str| *x, &toks(s)).len();
        assert_eq!(parse(&["N", "*", "N"]), 1);
        assert_eq!(parse(&["N", "*", "N", "*", "N"]), 2);
        assert_eq!(
            g.check_ambiguity(&"e", 8),
            Ok(Ambiguity::Ambiguous(toks(&["N", "*", "N", "*", "N"])))
        );
    }

    /// Every string an Earley recognizer accepts gets a tree, and none
    /// other does, on random grammars of four nonterminals and every
    /// string of up to four tokens, shortest first.
    #[test]
    fn the_forest_finds_what_earley_accepts() {
        use proptest::prelude::*;
        use proptest::strategy::ValueTree;
        type Row = (char, Vec<Sym<char, char, char>>);
        const NTS: [char; 4] = ['S', 'A', 'B', 'C'];
        let symbol = prop_oneof![
            3 => prop_oneof![Just('a'), Just('b')].prop_map(Sym::Exact),
            1 => Just(Sym::Payload('p')),
            3 => (0..NTS.len()).prop_map(|i| Sym::NonTerm(NTS[i])),
        ];
        let rows = proptest::collection::vec(
            proptest::collection::vec(proptest::collection::vec(symbol, 0..4), 1..4),
            NTS.len(),
        );
        fn earley(rows: &[Row], input: &[Tok<char, char>]) -> bool {
            let n = input.len();
            let mut sets = vec![BTreeSet::<(usize, usize, usize)>::new(); n + 1];
            sets[0].extend(rows.iter().enumerate().filter(|(_, r)| r.0 == 'S').map(|(i, _)| (i, 0, 0)));
            for i in 0..=n {
                loop {
                    let before = sets[i].len();
                    for (r, dot, from) in sets[i].clone() {
                        match rows[r].1.get(dot) {
                            None => {
                                for (pr, pd, po) in sets[from].clone() {
                                    if rows[pr].1.get(pd) == Some(&Sym::NonTerm(rows[r].0)) {
                                        sets[i].insert((pr, pd + 1, po));
                                    }
                                }
                            }
                            Some(Sym::NonTerm(x)) => {
                                sets[i].extend(rows.iter().enumerate().filter(|(_, r)| r.0 == *x).map(|(j, _)| (j, 0, i)));
                            }
                            Some(_) => {}
                        }
                    }
                    if sets[i].len() == before {
                        break;
                    }
                }
                if i < n {
                    for (r, dot, from) in sets[i].clone() {
                        let fits = match (rows[r].1.get(dot), &input[i]) {
                            (Some(Sym::Exact(a)), Tok::Exact(b)) | (Some(Sym::Payload(a)), Tok::Payload(b)) => a == b,
                            _ => false,
                        };
                        if fits {
                            sets[i + 1].insert((r, dot + 1, from));
                        }
                    }
                }
            }
            sets[n].iter().any(|&(r, dot, from)| from == 0 && rows[r].0 == 'S' && dot == rows[r].1.len())
        }
        let mut inputs: Vec<Vec<Tok<char, char>>> = vec![vec![]];
        let mut layer = inputs.clone();
        for _ in 0..4 {
            layer = layer
                .iter()
                .flat_map(|s| {
                    [Tok::Exact('a'), Tok::Exact('b'), Tok::Payload('p')].map(|t| [s.clone(), vec![t]].concat())
                })
                .collect();
            inputs.extend(layer.iter().cloned());
        }
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        for _ in 0..400 {
            let all = rows.new_tree(&mut runner).unwrap().current();
            let rows: Vec<Row> = all.into_iter().zip(NTS).flat_map(|(bodies, nt)| bodies.into_iter().map(move |b| (nt, b))).collect();
            let g = Grammar::<char, char, char, String, char>::from_prods(
                rows.iter().enumerate().map(|(i, (nt, b))| (*nt, *nt, Some(format!("p{i}")), b.clone())),
            )
            .unwrap();
            for input in &inputs {
                let trees = g.parse(&'S', |x: &char| *x, input).len();
                assert_eq!(trees > 0, earley(&rows, input), "{rows:?} on {input:?}");
                // A grammar this ambiguous costs seconds a string past here
                // (every tree is made and compared), and says no more.
                if trees > 64 {
                    break;
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Ambiguity checking (CheckCFGAmbiguity port)

    #[test]
    fn ambiguity_doc_grammar_is_clean() {
        let g = expr_grammar();
        assert_eq!(
            g.check_ambiguity(&"expr", 10),
            Ok(Ambiguity::SeemsUnambiguous)
        );
    }

    #[test]
    fn ambiguity_wrong_count() {
        let g = expr_grammar();
        assert_eq!(g.check_ambiguity(&"expr", 0), Err(AmbiguityError::WrongCount));
    }

    #[test]
    fn ambiguity_classic_associativity() {
        // e → e + e | id — the textbook ambiguity, visible at length 5.
        let g = G::from_prods([
            ("e", "e", Some("plus"), vec![n("e"), e("+"), n("e")]),
            ("e", "e", Some("id"), vec![p("id")]),
        ])
        .unwrap();
        assert_eq!(g.validate(&"e"), Ok(()));
        assert_eq!(
            g.check_ambiguity(&"e", 5),
            Ok(Ambiguity::Ambiguous(vec![
                pe("id"), ex("+"), pe("id"), ex("+"), pe("id"),
            ]))
        );
    }

    #[test]
    fn ambiguity_identical_productions() {
        let g = G::from_prods([
            ("e", "e", Some("x"), vec![e("x")]),
            ("e", "e", Some("y"), vec![e("x")]),
        ])
        .unwrap();
        assert_eq!(
            g.check_ambiguity(&"e", 3),
            Ok(Ambiguity::Ambiguous(vec![ex("x")]))
        );
    }

    #[test]
    fn ambiguity_empty_language() {
        // A self-referential production with no terminals: nothing derivable.
        let g = G::from_prods([("e", "e", Some("loop"), vec![n("e")])]).unwrap();
        assert_eq!(g.validate(&"e"), Ok(()));
        assert_eq!(g.check_ambiguity(&"e", 5), Ok(Ambiguity::EmptyLang));
    }

    #[test]
    fn ambiguity_o_test_grammar_is_clean() {
        let g = G::from_prods([
            ("X", "X", Some("0"), vec![p("X")]),
            ("X", "X", Some("1"), vec![n("X"), e("'")]),
            ("A", "A1", Some("0"), vec![n("X")]),
            ("A", "A1", None, vec![e("("), n("A0"), e(")")]),
            ("A", "A0", None, vec![n("A1")]),
            ("A", "A0", Some("1"), vec![n("A1"), e("->"), n("A0")]),
        ])
        .unwrap();
        assert_eq!(g.check_ambiguity(&"A0", 4), Ok(Ambiguity::SeemsUnambiguous));
    }

    /// The grammar of Safin's post ("this is why you should never use
    /// parser combinators and PEG"), with `t3 → t4 :: t0` the ambiguous
    /// original and `t3 → t4 :: t3` the unambiguous fix. Every
    /// nonterminal is its own node.
    fn pts(ann_tail: &'static str) -> G {
        G::from_prods([
            ("t0", "t0", Some("up"), vec![n("t1")]),
            (
                "t0",
                "t0",
                Some("pi"),
                vec![e("!!"), p("id"), e("::"), n("t0"), e("."), n("t0")],
            ),
            ("t1", "t1", Some("up"), vec![n("t2")]),
            ("t1", "t1", Some("imp"), vec![n("t2"), e("==>"), n("t1")]),
            ("t2", "t2", Some("up"), vec![n("t3")]),
            ("t3", "t3", Some("up"), vec![n("t4")]),
            ("t3", "t3", Some("ann"), vec![n("t4"), e("::"), n(ann_tail)]),
            (
                "t3",
                "t3",
                Some("lam"),
                vec![e("%"), p("id"), e("::"), n("t0"), e("."), n("t3")],
            ),
            ("t4", "t4", Some("up"), vec![n("t999")]),
            ("t999", "t999", Some("up"), vec![n("t1000")]),
            ("t999", "t999", Some("app"), vec![n("t999"), n("t1000")]),
            ("t1000", "t1000", Some("id"), vec![p("id")]),
            ("t1000", "t1000", Some("par"), vec![e("("), n("t0"), e(")")]),
        ])
        .unwrap()
    }

    /// The bug: the old expansion budget ran out and looked clean.
    /// The witness now holds at every limit: lengthening the search can
    /// never lose what a shorter one found.
    #[test]
    fn the_posts_grammar_is_ambiguous_at_every_limit() {
        let g = pts("t0");
        let witness = vec![
            Tok::Payload("id"),
            Tok::Exact("::"),
            Tok::Payload("id"),
            Tok::Exact("==>"),
            Tok::Payload("id"),
        ];
        assert_eq!(
            g.parse(&"t0", |x: &&'static str| *x, &witness).len(),
            2,
            "the post's two trees"
        );
        assert_eq!(g.check_ambiguity(&"t0", 4), Ok(Ambiguity::SeemsUnambiguous));
        for limit in 5..=12 {
            assert_eq!(
                g.check_ambiguity(&"t0", limit),
                Ok(Ambiguity::Ambiguous(witness.clone())),
                "limit {limit}"
            );
        }
    }

    #[test]
    fn the_posts_fixed_grammar_is_clean() {
        let g = pts("t3");
        assert!(g.compile(&"t0").unwrap().uses_lr());
        assert_eq!(g.check_ambiguity(&"t0", 8), Ok(Ambiguity::SeemsUnambiguous));
    }

    /// The bug's twin: a language whose shortest string is past the
    /// limit is not empty, it just has nothing to check.
    #[test]
    fn a_long_shortest_string_is_not_an_empty_language() {
        let body: Vec<_> = (0..10).map(|_| e("a")).collect();
        let g = G::from_prods([("s", "s", Some("p"), body)]).unwrap();
        assert_eq!(g.check_ambiguity(&"s", 3), Ok(Ambiguity::SeemsUnambiguous));
        assert_eq!(g.check_ambiguity(&"s", 10), Ok(Ambiguity::SeemsUnambiguous));
    }

    /// Running out of budget says so, and says how far it got.
    #[test]
    fn a_spent_cap_is_inconclusive_not_clean() {
        let g = expr_grammar();
        let Ok(Ambiguity::Inconclusive { reached }) =
            g.check_ambiguity_capped(&"expr", 12, 40)
        else {
            panic!("40 units cannot walk this language to 12");
        };
        assert!(reached < 12);
        assert_eq!(
            g.check_ambiguity_capped(&"expr", 3, 2_000_000),
            Ok(Ambiguity::SeemsUnambiguous)
        );
    }

    #[test]
    fn ambiguity_check_terminates_on_tokenless_cycles() {
        // a → ε | a a: infinitely many derivation trees, but `parse`
        // computes the least fixed point and returns one AST for each
        // string — the check mirrors the parser and terminates.
        let g = G::from_prods([
            ("a", "a", Some("empty"), vec![]),
            ("a", "a", Some("dup"), vec![n("a"), n("a")]),
        ])
        .unwrap();
        assert_eq!(g.validate(&"a"), Ok(()));
        assert_eq!(g.check_ambiguity(&"a", 3), Ok(Ambiguity::SeemsUnambiguous));
    }

    // -----------------------------------------------------------------
    // Compiled parser / LR promotion

    fn o_test_grammar() -> G {
        G::from_prods([
            ("X", "X", Some("0"), vec![p("X")]),
            ("X", "X", Some("1"), vec![n("X"), e("'")]),
            ("A", "A1", Some("0"), vec![n("X")]),
            ("A", "A1", None, vec![e("("), n("A0"), e(")")]),
            ("A", "A0", None, vec![n("A1")]),
            ("A", "A0", Some("1"), vec![n("A1"), e("->"), n("A0")]),
        ])
        .unwrap()
    }

    /// All token sequences over an alphabet up to length `max_len`
    /// (5-symbol alphabet, length 4 → 781 sequences).
    fn all_sequences<T: Clone>(alphabet: &[T], max_len: usize) -> Vec<Vec<T>> {
        let mut out = vec![Vec::new()];
        for _ in 0..max_len {
            let mut next = Vec::new();
            for seq in &out {
                for t in alphabet {
                    let mut s = seq.clone();
                    s.push(t.clone());
                    next.push(s);
                }
            }
            out.extend(next);
        }
        out
    }

    #[test]
    fn lr_promotion_eligibility() {
        assert!(expr_grammar().compile(&"expr").unwrap().uses_lr());
        assert!(o_test_grammar().compile(&"A0").unwrap().uses_lr());

        // Nullable grammar still promotes.
        let g = G::from_prods([
            ("e", "e", Some("empty"), vec![]),
            ("e", "e", Some("one"), vec![e("x")]),
            ("e", "e", Some("pair"), vec![e("("), n("e"), e(")")]),
        ])
        .unwrap();
        assert!(g.compile(&"e").unwrap().uses_lr());

        // The ambiguous e → e + e | id has shift/reduce conflicts.
        let g = G::from_prods([
            ("e", "e", Some("plus"), vec![n("e"), e("+"), n("e")]),
            ("e", "e", Some("id"), vec![p("id")]),
        ])
        .unwrap();
        assert!(!g.compile(&"e").unwrap().uses_lr());
    }

    #[test]
    /// The doc grammar's is a property in tests/cfg.rs.
    fn compiled_parser_matches_forest_exhaustively() {
        let cases: Vec<(G, &'static str, Vec<T>)> = vec![
            (
                o_test_grammar(),
                "A0",
                vec![pe("X"), ex("->"), ex("("), ex(")"), ex("'")],
            ),
            (
                {
                    G::from_prods([
                        ("e", "e", Some("empty"), vec![]),
                        ("e", "e", Some("one"), vec![e("x")]),
                        ("e", "e", Some("pair"), vec![e("("), n("e"), e(")")]),
                    ])
                    .unwrap()
                },
                "e",
                vec![ex("x"), ex("("), ex(")")],
            ),
        ];
        for (grammar, start, alphabet) in cases {
            let conv = |_: &&'static str| "id";
            let compiled = grammar.compile(&start).unwrap();
            assert!(
                compiled.uses_lr(),
                "expected LR promotion for this grammar"
            );
            for tokens in all_sequences(&alphabet, 4) {
                assert_eq!(
                    compiled.parse(conv, &tokens),
                    grammar.parse(&start, conv, &tokens),
                    "engine divergence on {tokens:?}"
                );
            }
        }
    }

    #[test]
    fn compiled_parser_forest_fallback_matches() {
        // Ambiguous grammar: LR fails, the compiled parser uses the
        // forest, and both-return-two-ASTs behavior is preserved.
        let g = G::from_prods([
            ("e", "e", Some("plus"), vec![n("e"), e("+"), n("e")]),
            ("e", "e", Some("id"), vec![p("id")]),
        ])
        .unwrap();
        let compiled = g.compile(&"e").unwrap();
        assert!(!compiled.uses_lr());
        let conv = |_: &&'static str| "id";
        let tokens = parse_toks(&[pe("id"), ex("+"), pe("id"), ex("+"), pe("id")]);
        assert_eq!(compiled.parse(conv, &tokens).len(), 2);
        assert_eq!(
            compiled.parse(conv, &tokens),
            g.parse(&"e", conv, &tokens)
        );
    }

    #[test]
    fn deep_trees_print_and_parse_without_overflow() {
        // A 100k-deep left-nested chain: recursive printing would blow
        // the native stack (and recursive equality too). The worklist
        // printer and the iterative LR parser handle it.
        let g = expr_grammar();
        let compiled = g.compile(&"expr").unwrap();
        let conv = |_: &&'static str| "id";
        let mut ast = id("a");
        for _ in 0..100_000 {
            ast = nd("expr", "plus", vec![ast, id("a")]);
        }
        let printed = g.print(&"expr", conv, &ast).unwrap();
        assert_eq!(printed.len(), 200_001);

        let reparsed = compiled.parse(conv, &printed);
        assert_eq!(reparsed.len(), 1);

        // Iterative node count instead of recursive equality.
        fn count_nodes(t: &A) -> usize {
            let mut stack = vec![t];
            let mut n = 0;
            while let Some(t) = stack.pop() {
                match t {
                    A::Terminal(_) => n += 1,
                    A::NonTerminal { children, .. } => {
                        n += 1;
                        stack.extend(children.iter());
                    }
                }
            }
            n
        }
        assert_eq!(count_nodes(&reparsed[0]), count_nodes(&ast));
        // Dropping a tree this deep recurses in drop glue (the known
        // remaining recursion — arena ASTs would fix it); keep the test
        // about print/parse by skipping it.
        std::mem::forget((ast, reparsed));
    }

    #[test]
    fn language_emptiness_is_exact() {
        // The productivity fixed point answers exactly, where a
        // budgeted enumeration cannot: this grammar is conflict-free
        // (it would promote to LR) yet derives nothing.
        let empty = G::from_prods([
            ("s", "s", Some("more"), vec![e("a"), n("s")]),
        ])
        .unwrap();
        assert!(empty.language_is_empty(&"s"));
        // A productive chain through a link-cycled grammar (o.test's
        // A0/A1 shape): not empty.
        assert!(!expr_grammar().language_is_empty(&"expr"));
        // Empty through mutual recursion without a base case.
        let mutual = G::from_prods([
            ("s", "s", Some("one"), vec![n("t")]),
            ("t", "t", Some("two"), vec![n("s")]),
        ])
        .unwrap();
        assert!(mutual.language_is_empty(&"s"));
    }
}
