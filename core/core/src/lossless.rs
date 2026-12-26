//! A lossless tree: every token of the input in the tree, the layout and
//! comments between them kept beside the tokens, and a parent for every
//! node and token, so the tree prints back to its input byte for byte.
//!
//! Built from the reduce tape a grammar's `parse_kinds` writes, as the
//! typed fold is, over the lexer's whole scan: the tokens the rules see
//! and the ones they don't (`ignore`), with the bytes no token covers.
//!
//! **The rule for trivia.** Whatever is between two tokens the rules see
//! (layout the lexer skips, a comment, any token `ignore`d) is the
//! *leading trivia* of the token after it; what is after the last one is
//! the tree's *trailing trivia*. Nothing is ever in two places and
//! nothing is dropped: the input is, in order, each token's leading
//! trivia then its text, then the trailing trivia.
//!
//! A node is a production of the grammar as it was lowered, the sugar's
//! too (`expr$lvl1`, `bind$rep2`): a list `x*` is a chain of its
//! productions, an operator tier a node of the tier. A rule that only
//! passes its one symbol on (a link) is no node.

use std::fmt::{self, Display, Write as _};
use std::marker::PhantomData;

use crate::span::Span;
use crate::lr::RuleId;
use crate::tape::{Child, Reduction, RuleShape, RuleSym};

/// A stretch of trivia: a token the rules don't see, by its kind, or
/// bytes no token covers ([`Piece::LAYOUT`]), the layout a lexer skips;
/// or, `skipped`, a token a repair left out (see [`crate::recover`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub kind: u32,
    pub span: Span,
    pub skipped: bool,
}

impl Piece {
    /// The kind of a piece that is no token: bytes no token covers,
    /// the layout a lexer skips. No lexer has this many kinds.
    pub const LAYOUT: u32 = u32::MAX;

    /// The token's kind, `None` for bytes no token covers.
    pub fn kind(&self) -> Option<u32> {
        (self.kind != Self::LAYOUT).then_some(self.kind)
    }
}

/// What a token of the scan is to the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A token the rules see.
    Token,
    /// Trivia: a token no rule sees.
    Trivia,
    /// Trivia too: a token the rules would see that a repair left out.
    Skipped,
}

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct NodeData {
    rule: RuleId,
    parent: u32,
    /// Its children in `kids`, `start..end`.
    kids: (u32, u32),
    /// Its tokens, `first..end`, contiguous as a node's tokens are.
    tokens: (u32, u32),
}

#[derive(Clone, Copy, Debug)]
struct TokenData {
    /// The kind, as the lexer counts it: a `u32`, a lexer built while a
    /// program running having more than a byte's worth.
    kind: u32,
    span: Span,
    parent: u32,
    /// Its leading trivia in `trivia`, from here to the next token's.
    trivia: u32,
}

const _: () = assert!(std::mem::size_of::<TokenData>() == 20);

/// What a lossless tree reads a rule's shape through: a function of the
/// tape's rule id, as an emitted parser's `rule_shape` is, or the
/// grammar's own tables.
pub trait Shapes<Nd, Pr> {
    /// The shape of the rule a tape names.
    fn shape(&self, rule: RuleId) -> RuleShape<'_, Nd, Pr>;
}

impl<Nd, Pr> Shapes<Nd, Pr> for fn(RuleId) -> RuleShape<'static, Nd, Pr> {
    fn shape(&self, rule: RuleId) -> RuleShape<'_, Nd, Pr> {
        (self)(rule)
    }
}

/// A lossless tree over `input`, its node kinds and productions read
/// through `shape`, a function of a rule's id (the default) or
/// anything else that is [`Shapes`].
pub struct Lossless<'i, Nd: 'static, Pr: 'static, S = fn(RuleId) -> RuleShape<'static, Nd, Pr>> {
    input: &'i [u8],
    shape: S,
    /// What the shapes are of; no byte of it.
    of: PhantomData<fn() -> RuleShape<'static, Nd, Pr>>,
    nodes: Vec<NodeData>,
    kids: Vec<Child>,
    tokens: Vec<TokenData>,
    trivia: Vec<Piece>,
    root: Child,
}

/// What a scan and a tape make no tree: they are not of one parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch(pub &'static str);

impl Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the scan and the tape are not of one parse: {}", self.0)
    }
}

impl std::error::Error for Mismatch {}

impl<'i, Nd: 'static, Pr: 'static, S: Shapes<Nd, Pr>> Lossless<'i, Nd, Pr, S> {
    /// The tree of `input` from the lexer's whole scan (`kinds`, `spans`
    /// in order, the ones the rules don't see among them), `role` saying
    /// what each is by its index and kind, and the `tape` a successful
    /// `parse_kinds` wrote over the [`Role::Token`]s.
    ///
    /// A token a repair put in is one of an empty span, where it would
    /// stand; a lexer makes no empty token, so [`Lossless::missing`] says
    /// it.
    pub fn build<K: Copy + Into<u32>>(
        input: &'i [u8],
        kinds: &[K],
        spans: &[(u32, u32)],
        role: impl Fn(usize, u32) -> Role,
        tape: &[Reduction],
        shape: S,
    ) -> Result<Self, Mismatch> {
        if kinds.len() != spans.len() {
            return Err(Mismatch("one span a kind"));
        }
        // The tokens, each with the trivia before it.
        let mut tokens = Vec::with_capacity(kinds.len());
        let mut trivia = Vec::new();
        let mut at = 0u32;
        for (i, (&kind, &(from, to))) in kinds.iter().zip(spans).enumerate() {
            let kind = kind.into();
            if from < at || to < from || to as usize > input.len() {
                return Err(Mismatch("spans out of order"));
            }
            if from > at {
                trivia.push(Piece { kind: Piece::LAYOUT, span: Span::new(at, from), skipped: false });
            }
            at = to;
            match role(i, kind) {
                Role::Token => tokens.push(TokenData { kind, span: Span::new(from, to), parent: NONE, trivia: 0 }),
                role => trivia.push(Piece { kind, span: Span::new(from, to), skipped: role == Role::Skipped }),
            }
        }
        // `trivia` is in order: a token's leading trivia are the pieces
        // from the first one after the token before it.
        let mut starts = Vec::with_capacity(tokens.len());
        {
            let mut piece = 0usize;
            for token in &tokens {
                starts.push(piece as u32);
                while piece < trivia.len() && trivia[piece].span.start < token.span.start {
                    piece += 1;
                }
            }
        }
        for (token, start) in tokens.iter_mut().zip(starts) {
            token.trivia = start;
        }
        if (at as usize) < input.len() {
            trivia.push(Piece { kind: Piece::LAYOUT, span: Span::new(at, input.len() as u32), skipped: false });
        }

        // The fold, every symbol a child.
        let mut nodes: Vec<NodeData> = Vec::with_capacity(tape.len());
        let mut kids: Vec<Child> = Vec::with_capacity(tape.len() + tokens.len());
        let mut stack: Vec<(Child, u32)> = Vec::new();
        let mut scratch: Vec<Child> = Vec::new();
        for r in tape {
            let rule = shape.shape(r.rule);
            if r.end as usize > tokens.len() {
                return Err(Mismatch("a reduction past the tokens"));
            }
            scratch.clear();
            let mut cursor = r.end;
            for sym in rule.syms.iter().rev() {
                match sym {
                    RuleSym::Exact | RuleSym::Payload => {
                        cursor = cursor.checked_sub(1).ok_or(Mismatch("a terminal before the first token"))?;
                        scratch.push(Child::Token(cursor));
                    }
                    RuleSym::Nt => {
                        let (child, start) = stack.pop().ok_or(Mismatch("a rule of more than there is"))?;
                        scratch.push(child);
                        cursor = start;
                    }
                }
            }
            scratch.reverse();
            if rule.prod.is_some() {
                let id = nodes.len() as u32;
                let begin = kids.len() as u32;
                kids.extend_from_slice(&scratch);
                nodes.push(NodeData { rule: r.rule, parent: NONE, kids: (begin, kids.len() as u32), tokens: (cursor, r.end) });
                stack.push((Child::Node(id), cursor));
            } else {
                if scratch.len() != 1 {
                    return Err(Mismatch("a link of other than one symbol"));
                }
                stack.push((scratch[0], cursor));
            }
        }
        let root = match (stack.pop(), stack.is_empty()) {
            (Some((root, 0)), true) => root,
            (None, _) if tokens.is_empty() => return Err(Mismatch("no reduction")),
            _ => return Err(Mismatch("more than one tree")),
        };
        // Parents, and every token in the tree once.
        let mut owned = 0usize;
        for id in 0..nodes.len() {
            let (from, to) = nodes[id].kids;
            for k in from..to {
                match kids[k as usize] {
                    Child::Node(n) => nodes[n as usize].parent = id as u32,
                    Child::Token(t) => {
                        tokens[t as usize].parent = id as u32;
                        owned += 1;
                    }
                }
            }
        }
        let loose = matches!(root, Child::Token(_)) as usize;
        if owned + loose != tokens.len() {
            return Err(Mismatch("a token in no node"));
        }
        Ok(Lossless { input, shape, of: PhantomData, nodes, kids, tokens, trivia, root })
    }

    /// The input the tree is of.
    pub fn input(&self) -> &'i [u8] {
        self.input
    }

    pub fn root(&self) -> Child {
        self.root
    }

    /// The number of nodes.
    pub fn nodes(&self) -> usize {
        self.nodes.len()
    }

    /// The number of tokens the rules see.
    pub fn tokens(&self) -> usize {
        self.tokens.len()
    }

    /// The grammar's nonterminal `node` is of.
    pub fn kind(&self, node: u32) -> &Nd {
        self.shape.shape(self.nodes[node as usize].rule).node
    }

    /// The production `node` is of.
    pub fn prod(&self, node: u32) -> &Pr {
        self.shape.shape(self.nodes[node as usize].rule).prod.expect("a node is of a production")
    }

    /// The tape's rule id of `node`.
    pub fn rule(&self, node: u32) -> RuleId {
        self.nodes[node as usize].rule
    }

    /// The children of `node`, left to right, tokens with them.
    pub fn children(&self, node: u32) -> &[Child] {
        let (from, to) = self.nodes[node as usize].kids;
        &self.kids[from as usize..to as usize]
    }

    /// The node `element` is a child of; `None` for the root.
    pub fn parent(&self, element: Child) -> Option<u32> {
        let parent = match element {
            Child::Node(n) => self.nodes[n as usize].parent,
            Child::Token(t) => self.tokens[t as usize].parent,
        };
        (parent != NONE).then_some(parent)
    }

    /// The lexer's kind of token `token`.
    pub fn token_kind(&self, token: u32) -> u32 {
        self.tokens[token as usize].kind
    }

    /// Whether `token` is one a repair put in, of no bytes.
    pub fn missing(&self, token: u32) -> bool {
        self.tokens[token as usize].span.is_empty()
    }

    /// The bytes of `token`, no trivia.
    pub fn token_text(&self, token: u32) -> &'i [u8] {
        &self.input[self.tokens[token as usize].span.range()]
    }

    /// The trivia before `token`.
    pub fn leading(&self, token: u32) -> &[Piece] {
        let from = self.tokens[token as usize].trivia as usize;
        let to = self.tokens.get(token as usize + 1).map_or(self.trailing_start(), |t| t.trivia as usize);
        &self.trivia[from..to]
    }

    /// The trivia after the last token.
    pub fn trailing(&self) -> &[Piece] {
        &self.trivia[self.trailing_start()..]
    }

    fn trailing_start(&self) -> usize {
        let end = self.tokens.last().map_or(0, |t| t.span.end);
        self.trivia.partition_point(|p| p.span.start < end)
    }

    /// Where `element` stands, its first token's start to its last one's
    /// end, no trivia; a node of no tokens is empty where the token
    /// before it ends.
    pub fn span(&self, element: Child) -> Span {
        match element {
            Child::Token(t) => self.tokens[t as usize].span,
            Child::Node(n) => {
                let (first, end) = self.nodes[n as usize].tokens;
                if first < end {
                    Span::new(self.tokens[first as usize].span.start, self.tokens[end as usize - 1].span.end)
                } else {
                    let at = if first == 0 { 0 } else { self.tokens[first as usize - 1].span.end };
                    Span::new(at, at)
                }
            }
        }
    }

    /// The tree printed: every token by a walk of the tree, each after its
    /// leading trivia, then the trailing trivia. The input, byte for byte.
    pub fn print(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.input.len());
        self.walk(|element| {
            if let Child::Token(t) = element {
                for piece in self.leading(t) {
                    out.extend_from_slice(&self.input[piece.span.range()]);
                }
                out.extend_from_slice(self.token_text(t));
            }
        });
        for piece in self.trailing() {
            out.extend_from_slice(&self.input[piece.span.range()]);
        }
        out
    }

    /// Every element in document order, parents before their children,
    /// with no recursion.
    pub fn walk(&self, mut visit: impl FnMut(Child)) {
        let mut stack = vec![self.root];
        while let Some(element) = stack.pop() {
            visit(element);
            if let Child::Node(n) = element {
                stack.extend(self.children(n).iter().rev());
            }
        }
    }
}

impl<Nd: Display + 'static, Pr: Display + 'static, S: Shapes<Nd, Pr>> Lossless<'_, Nd, Pr, S> {
    /// The tree as an S-expression, one node a line, for snapshots:
    /// `(rule:production …)`, a token its text quoted, trivia not shown.
    pub fn sexp(&self) -> String {
        let mut out = String::new();
        let mut stack: Vec<(Child, usize, bool)> = vec![(self.root, 0, false)];
        while let Some((element, depth, close)) = stack.pop() {
            if close {
                out.push(')');
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            for _ in 0..depth {
                out.push_str("  ");
            }
            match element {
                Child::Token(t) => {
                    let _ = write!(out, "{:?}", String::from_utf8_lossy(self.token_text(t)));
                }
                Child::Node(n) => {
                    let _ = write!(out, "({}:{}", self.kind(n), self.prod(n));
                    stack.push((element, depth, true));
                    for &child in self.children(n).iter().rev() {
                        stack.push((child, depth + 1, false));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // e → e '+' n | n ; n → Num. Rules: 0 `e → e + n` (add), 1 `e → n`
    // (a link), 2 `n → Num` (num). `SHAPE` is it as the pointer a
    // grammar's `rule_shape` is, what the default `S` is.
    type Shape = fn(RuleId) -> RuleShape<'static, &'static str, &'static str>;
    const SHAPE: Shape = shape;
    fn shape(rule: RuleId) -> RuleShape<'static, &'static str, &'static str> {
        const ADD: &[RuleSym] = &[RuleSym::Nt, RuleSym::Exact, RuleSym::Nt];
        const LINK: &[RuleSym] = &[RuleSym::Nt];
        const NUM: &[RuleSym] = &[RuleSym::Payload];
        match rule {
            RuleId(0) => RuleShape { node: &"e", prod: Some(&"add"), syms: ADD },
            RuleId(1) => RuleShape { node: &"e", prod: None, syms: LINK },
            _ => RuleShape { node: &"n", prod: Some(&"num"), syms: NUM },
        }
    }

    #[test]
    fn a_tree_prints_back_its_input() {
        // ` 1 + #c\n2 ` with `#c` a comment the rules don't see (kind 9).
        let input = b" 1 + #c\n2 ";
        let kinds = [0u8, 1, 9, 0];
        let spans = [(1, 2), (3, 4), (5, 7), (8, 9)];
        let tape = [
            Reduction { rule: RuleId(2), end: 1 },
            Reduction { rule: RuleId(1), end: 1 },
            Reduction { rule: RuleId(2), end: 3 },
            Reduction { rule: RuleId(0), end: 3 },
        ];
        let tree = Lossless::build(input, &kinds, &spans, |_, k| if k == 9 { Role::Trivia } else { Role::Token }, &tape, SHAPE).unwrap();
        assert_eq!(tree.print(), input);
        assert_eq!(tree.sexp(), "(e:add\n  (n:num\n    \"1\")\n  \"+\"\n  (n:num\n    \"2\"))");
        let Child::Node(root) = tree.root() else { panic!() };
        assert_eq!(tree.span(tree.root()), Span::new(1, 9));
        assert_eq!(tree.parent(Child::Token(1)), Some(root));
        assert_eq!(tree.parent(tree.root()), None);
        // The comment and the newline before `2` are its; the space at the end the tree's.
        assert_eq!(tree.leading(2), &[Piece { kind: Piece::LAYOUT, span: Span::new(4, 5), skipped: false }, Piece { kind: 9, span: Span::new(5, 7), skipped: false }, Piece { kind: Piece::LAYOUT, span: Span::new(7, 8), skipped: false }]);
        assert_eq!(tree.leading(0), &[Piece { kind: Piece::LAYOUT, span: Span::new(0, 1), skipped: false }]);
        assert_eq!(tree.trailing(), &[Piece { kind: Piece::LAYOUT, span: Span::new(9, 10), skipped: false }]);
        assert_eq!((tree.leading(2)[1].kind(), tree.leading(2)[0].kind()), (Some(9), None));
        let Child::Node(two) = tree.children(root)[2] else { panic!() };
        assert_eq!(tree.parent(Child::Node(two)), Some(root));
        assert_eq!(tree.parent(Child::Token(2)), Some(two));
        // The kinds of a lexer built while a program runs, counted in a
        // `u32` past a byte; the same tree.
        let kinds = [300u32, 301, 9, 300];
        let tree = Lossless::build(input, &kinds, &spans, |_, k| if k == 9 { Role::Trivia } else { Role::Token }, &tape, SHAPE).unwrap();
        assert_eq!(tree.print(), input);
        assert_eq!((tree.token_kind(0), tree.token_kind(1), tree.token_kind(2)), (300, 301, 300));
        // Shapes that are the tables themselves, not a function.
        let rules = [shape(RuleId(0)), shape(RuleId(1)), shape(RuleId(2))];
        let tree = Lossless::build(input, &kinds, &spans, |_, k| if k == 9 { Role::Trivia } else { Role::Token }, &tape, rules).unwrap();
        assert_eq!(tree.print(), input);
        assert_eq!(tree.sexp(), "(e:add\n  (n:num\n    \"1\")\n  \"+\"\n  (n:num\n    \"2\"))");
    }

    #[test]
    fn a_tape_of_another_parse_is_refused() {
        let kinds = [0u8];
        let spans = [(0, 1)];
        let tape = [Reduction { rule: RuleId(0), end: 1 }];
        assert!(Lossless::build(b"1", &kinds, &spans, |_, _| Role::Token, &tape, SHAPE).is_err());
        // A span past the input's end.
        assert_eq!(Lossless::build(b"1", &kinds, &[(0, 2)], |_, _| Role::Token, &tape, SHAPE).err(), Some(Mismatch("spans out of order")));
    }

    /// Shapes as an array of them, the tape's rule id an index.
    impl<const N: usize> Shapes<&'static str, &'static str> for [RuleShape<'static, &'static str, &'static str>; N] {
        fn shape(&self, rule: RuleId) -> RuleShape<'_, &'static str, &'static str> {
            self[rule.0 as usize]
        }
    }
}
