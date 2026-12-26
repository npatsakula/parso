//! The reduce tape and the flat tree folded from it.
//!
//! An LR parse is determined by its reductions. With the token kinds
//! beside it, the tape holds everything the boxed [`Ast`] holds, at one
//! flat entry per reduction. [`Tree`] is the walkable form: post-order
//! nodes in one array and their children in another, so a typed fold is
//! a single forward loop with no recursion and nesting can't overflow
//! the call stack.

use crate::cfg::Ast;
use crate::lr::RuleId;

/// One reduction: the rule, and how many tokens had been shifted when it
/// fired. The count locates the rule's terminals, which a sequence of
/// rule ids alone can't do in a forward pass.
///
/// Laid out as C lays it, the rule and then the count: a back end that
/// is code made while a program runs writes these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Reduction {
    pub rule: RuleId,
    pub end: u32,
}

/// One right-hand-side symbol, as the fold needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleSym {
    /// An exact terminal: it occupies a token and yields no child.
    Exact,
    /// A payload terminal: a token child.
    Payload,
    /// A nonterminal: a subtree child.
    Nt,
}

/// A rule's shape. `prod: None` is a transparent link, which produces no
/// node and passes its one child up.
#[derive(Clone, Copy, Debug)]
pub struct RuleShape<'a, Nd, Pr> {
    pub node: &'a Nd,
    pub prod: Option<&'a Pr>,
    pub syms: &'a [RuleSym],
}

/// A child of a node, of a [`Tree`] or a
/// [`Lossless`](crate::lossless::Lossless) tree: a token or a node, each
/// by its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Child {
    /// The token at this index in the input's token array.
    Token(u32),
    /// The node at this index in [`Tree`].
    Node(u32),
}

const TOKEN_BIT: u32 = 1 << 31;

#[inline(always)]
fn pack(c: Child) -> u32 {
    match c {
        Child::Token(i) => i | TOKEN_BIT,
        Child::Node(i) => i,
    }
}

#[inline(always)]
fn unpack(v: u32) -> Child {
    if v & TOKEN_BIT != 0 {
        Child::Token(v & !TOKEN_BIT)
    } else {
        Child::Node(v)
    }
}

/// A parse tree in post-order, with buffers that can be reused across
/// documents.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    /// Per node: its rule and where its children start in `kids`. They
    /// end where the next node's start.
    nodes: Vec<(RuleId, u32)>,
    kids: Vec<u32>,
    root: u32,
    /// The fold's value stack: packed child, first token of its span.
    stack: Vec<(u32, u32)>,
}

impl Tree {
    /// An empty tree, ready for [`Tree::fold`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces this tree with the one `tape` encodes. `tape` must come
    /// from a successful parse under the same rules.
    pub fn fold<Nd, Pr>(&mut self, rules: &[RuleShape<'_, Nd, Pr>], tape: &[Reduction]) {
        self.nodes.clear();
        self.kids.clear();
        self.stack.clear();
        self.nodes.reserve(tape.len());
        for r in tape {
            let rule = &rules[r.rule.0 as usize];
            let at = self.kids.len();
            // Right to left: each symbol's span ends where the next one
            // starts, the last ending at `r.end`.
            let mut cursor = r.end;
            for sym in rule.syms.iter().rev() {
                match sym {
                    RuleSym::Exact => cursor -= 1,
                    RuleSym::Payload => {
                        cursor -= 1;
                        self.kids.push(pack(Child::Token(cursor)));
                    }
                    RuleSym::Nt => {
                        let (child, start) = self.stack.pop().expect("tape matches the rules");
                        self.kids.push(child);
                        cursor = start;
                    }
                }
            }
            self.kids[at..].reverse();
            if rule.prod.is_some() {
                let id = self.nodes.len() as u32;
                self.nodes.push((r.rule, at as u32));
                self.stack.push((pack(Child::Node(id)), cursor));
            } else {
                // A link adds no node: its one child takes this span.
                let child = self.kids.pop().expect("a link carries one child");
                debug_assert_eq!(self.kids.len(), at);
                self.stack.push((child, cursor));
            }
        }
        let (root, _) = self.stack.pop().expect("a parse reduces at least once");
        self.root = root;
    }

    /// The root.
    pub fn root(&self) -> Child {
        unpack(self.root)
    }

    /// Node count, links excluded.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// The rule that built `node`, or `None` for an index outside this tree.
    pub fn rule(&self, node: u32) -> Option<RuleId> {
        self.nodes.get(node as usize).map(|n| n.0)
    }

    /// The children of `node`, left to right, or `None` for an index outside this tree.
    pub fn children(
        &self,
        node: u32,
    ) -> Option<impl DoubleEndedIterator<Item = Child> + ExactSizeIterator + '_> {
        let i = node as usize;
        let start = self.nodes.get(i)?.1 as usize;
        let end = self
            .nodes
            .get(i + 1)
            .map_or(self.kids.len(), |n| n.1 as usize);
        Some(self.kids[start..end].iter().map(|&v| unpack(v)))
    }

    /// Folds every node into a value, children before parents, with no
    /// recursion. `token` lifts a token index and `node` builds a parent
    /// from its rule and its children's values, draining the vector it's
    /// given.
    pub fn visit<T>(
        &self,
        mut token: impl FnMut(u32) -> T,
        mut node: impl FnMut(RuleId, &mut Vec<T>) -> T,
    ) -> T {
        let mut values: Vec<Option<T>> = Vec::with_capacity(self.nodes.len());
        let mut args: Vec<T> = Vec::new();
        for id in 0..self.nodes.len() as u32 {
            args.clear();
            for c in self.children(id).expect("each post-order id names a node") {
                args.push(match c {
                    Child::Token(t) => token(t),
                    Child::Node(n) => values[n as usize]
                        .take()
                        .expect("each node has one parent"),
                });
            }
            let v = node(
                self.rule(id).expect("each post-order id names a node"),
                &mut args,
            );
            values.push(Some(v));
        }
        match self.root() {
            Child::Token(t) => token(t),
            Child::Node(n) => values[n as usize].take().expect("the root is unconsumed"),
        }
    }

    /// The boxed form, equal to what `Lr::parse` returns for this input.
    pub fn to_ast<Pl, Nd: Clone, Pr: Clone>(
        &self,
        rules: &[RuleShape<'_, Nd, Pr>],
        mut payload: impl FnMut(u32) -> Pl,
    ) -> Ast<Pl, Nd, Pr> {
        self.visit(
            |t| Ast::Terminal(payload(t)),
            |r, args| {
                let rule = &rules[r.0 as usize];
                Ast::NonTerminal {
                    node: rule.node.clone(),
                    prod: rule.prod.expect("links produce no node").clone(),
                    children: std::mem::take(args),
                }
            },
        )
    }
}
