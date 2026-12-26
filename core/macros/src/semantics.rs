//! The custom semantics: what `semantics;` in `grammar!` and `parser!`
//! emits, a `semantics` module in the grammar's own. A trait with an
//! associated type per rule, inline group and positioned action, and a
//! fallible method per production or action, which a user implements over
//! their own state; the module's `parse` runs the LR tier and calls each
//! method once, where its production or completed action prefix reduces,
//! with the values it consumes and its span. The same run is a session
//! the caller keeps, `Parser`: a token at a time, stopping once after each
//! positioned action, its method run and its value on its stack, and going
//! on from there without running it again.
//!
//! Where one token decides every production, the session descends through
//! the productions instead of driving the LR walk: each production open is
//! a frame holding what it has collected so far, a completed child's value
//! goes into its parent's frame once, and each method runs where the LR
//! walk would make its reduction — a rule of one symbol as its symbol is
//! taken, any other on the lookahead the tables reduce it on, which
//! [`crate::descent::schedule`] reads of them. The tape fold stays the
//! reference for both.
//!
//! Where `output` names the methods a session stops after, the descent is
//! written in commit regions instead: from one stop to the next, the
//! productions that hold no stop run in one straight walk with what they
//! collect in locals, and only a production still open at a stop is kept on
//! the stack, a continuation the walk comes back to by its dot. A loop of
//! the region's own piles its recursive productions' carriers up and folds
//! them when its end is seen, with no recursion of Rust's; a grammar whose
//! loops recurse elsewhere than in a last position, or whose recursive
//! productions carry different things, keeps the frames. The walk stops for
//! a token where it must look at one, and a scanning session, which has the
//! tokens, runs a region through without stopping: the state between stops
//! is never materialized on the scanning path.
//!
//! What a symbol becomes: an exact terminal nothing, a payload terminal
//! its text, a rule that rule's type. Sugar reads as what it means: `x?`
//! an `Option`, `x*`, `x+` and `sep(x, s)` a `Vec`, a group a type of its
//! own, in input order. Nothing is asked of a user's types: no box, no
//! clone, no default. On a syntax error, actions already run are not
//! rolled back; the syntax error takes priority, and the tape entry point
//! is the transactional alternative that recognizes the whole input before
//! calling an action. A session's is the other way round: a method's error
//! is its last word, said at once, where the batch walks on past it to let a
//! syntax error be found.

use std::collections::{BTreeMap, BTreeSet};

use parso_core::gplan::PlanSym;
use parso_core::lr::{Col, ExpectedTerm, Nt, Term};
use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};

use crate::ast::{surface_syms, NameSpans};
use crate::descent::{Decision, MacroLr, MacroPlan, Schedule};
use parso_dsl::grammar::{Made, NEXT_TIER};

/// What a nonterminal is, as the lowering says it ([`Made`]), a group's
/// number aside.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Rule,
    Group,
    Opt,
    Rep,
    Sep,
    Tail,
    /// `sep_trailing(x, s)`, `sep1_trailing(x, s)`.
    Trail,
    /// The synthetic production of `@name`, whose associated type is the
    /// action's output.
    Action,
    /// A tier of a rule that has them: no type of its own, its
    /// productions being the rule's.
    Tier,
    /// A structural rule omitted from `Semantics` via `silent`: no
    /// associated type, no trait methods, no nesting bump.
    Silent,
}

fn class_of(made: Made) -> Class {
    match made {
        Made::Rule => Class::Rule,
        Made::Group(_) => Class::Group,
        Made::Opt => Class::Opt,
        Made::Rep => Class::Rep,
        Made::Trail => Class::Trail,
        Made::Action => Class::Action,
        Made::Sep => Class::Sep,
        Made::Tail => Class::Tail,
        Made::Tier => Class::Tier,
    }
}

/// `members_rest` → `MembersRest`, `true` → `True`, `alt0` → `Alt0`.
fn camel(name: &str) -> String {
    let name = name.strip_prefix("r#").unwrap_or(name);
    let mut out = String::new();
    for part in name.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()) {
        let mut cs = part.chars();
        let first = cs.next().expect("non-empty");
        out.extend(first.to_uppercase());
        out.push_str(cs.as_str());
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'N');
    }
    out
}

/// `members_rest` and `members-rest` → `members_rest`: a method's name
/// is made of a rule's and a label's, each lowercased and split on what
/// is not a letter or a digit.
fn snake(name: &str) -> String {
    name.strip_prefix("r#").unwrap_or(name)
        .split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).map(str::to_lowercase).collect::<Vec<_>>().join("_")
}

/// How a rule's type is written: `S::Expr` in the fold's stacks, where
/// `S` is the implementor, `Self::Expr` in the trait.
#[derive(Clone, Copy)]
enum Via {
    S,
    Self_,
}

/// One nonterminal's value stack, `s3` the third's.
fn stack(a: u32) -> Ident {
    format_ident!("s{}", a)
}

/// A rule's production complete, as the method its reduction calls,
/// `r7` the seventh rule's: the tape fold calls it, and a reduction sink
/// is to as well, so all run one piece of code.
fn action(r: u32) -> Ident {
    format_ident!("r{}", r)
}

/// A name as Rust has it, where the DSL wrote it: a keyword or another
/// non-identifier spelling raw, and a name Rust cannot write even raw
/// refused at its place.
fn ident(name: &str, span: Span) -> syn::Result<Ident> {
    if matches!(name, "self" | "Self" | "super" | "crate" | "_") {
        return Err(syn::Error::new(span, format!("`semantics`: `{name}` can't name a rule, group or action")));
    }
    Ok(match syn::parse_str::<Ident>(name) {
        Ok(id) => id,
        Err(_) => Ident::new_raw(name, span),
    })
}

/// Where a group's type is named by the field that holds it: `op:( … )`
/// in rule `expr` is `ExprOp`, where no other group would be.
struct GroupName {
    ty: String,
    /// The middle of its methods' names: the field's, snake cased.
    mid: String,
}

/// The grammar as its semantics are written from, the walk of it run
/// once: every nonterminal's class, name and rules. The emitters below
/// read it.
struct Model<'a, 'g> {
    plan: &'a MacroPlan<'g>,
    /// The start rule's nonterminal.
    start: u32,
    n: usize,
    /// The methods a session stops after, by `output`: `None` where every
    /// positioned action is one.
    commits: Option<BTreeSet<String>>,
    /// What each nonterminal is and of which rule, as the lowering
    /// says it: a group's rule is the one it is written in.
    origin: Vec<(&'a str, Made)>,
    class: Vec<Class>,
    /// A tier's rule, and for every other nonterminal itself.
    canon: Vec<u32>,
    /// The rules of each nonterminal, in the grammar's order, `$next`
    /// aside.
    rules_of: Vec<Vec<u32>>,
    /// The type of a rule's, group's or action's value, where it has one.
    types: Vec<Option<Ident>>,
    /// A group's methods' middle, `op` or `group3`.
    mids: Vec<String>,
    spans: &'a NameSpans<'a>,
}

/// What the fold's emission is: the value stacks the `Build` holds, a
/// field of each, the arms of `Build::reduce`, and the action methods a
/// reduction calls, each given the state its method runs on.
struct FoldOut {
    stacks: Vec<Ident>,
    stack_fields: Vec<TokenStream2>,
    arms: Vec<TokenStream2>,
    actions: Vec<TokenStream2>,
}

/// What the descent's emission is: a frame kind a production, the walk
/// that descends through them, the `Parser` the caller keeps over it, and
/// the batch entry.
struct FramesOut {
    kinds: TokenStream2,
    walk: TokenStream2,
    parser: TokenStream2,
    batch: TokenStream2,
    /// Whether the walk is written in commit regions: then a scanning
    /// session feeds the walk the chunk's tokens itself and `Scan` keeps
    /// no pause and no `next`.
    regions: bool,
}

/// The descent's writer: the grammar as its frames are written from, the
/// schedule the LR tables give it, and what every part of the walk is
/// written with.
struct Frames<'a, 'm, 'g> {
    model: &'a Model<'m, 'g>,
    schedule: &'a Schedule,
    runtime: &'a TokenStream2,
    nesting: Option<u32>,
    productions: Vec<u32>,
    syms_of: Vec<Vec<PlanSym>>,
    carriers_of: Vec<Vec<(usize, TokenStream2, Ident)>>,
    /// Of each nonterminal, the productions that name it and where: where
    /// a value of it goes.
    parents: Vec<Vec<(u32, usize)>>,
    first: Vec<BTreeSet<u32>>,
    nullable: Vec<bool>,
    follow: Vec<BTreeSet<u32>>,
}

impl<'a, 'm, 'g> Frames<'a, 'm, 'g> {
    fn new(model: &'a Model<'m, 'g>, schedule: &'a Schedule, runtime: &'a TokenStream2, nesting: Option<u32>) -> syn::Result<Self> {
        let plan = model.plan;
        let productions: Vec<u32> = (1..plan.rules() as u32).filter(|&r| !model.is_next(r)).collect();
        let syms_of: Vec<Vec<PlanSym>> = (0..plan.rules() as u32).map(|r| model.syms(r)).collect();
        let carriers_of: Vec<Vec<(usize, TokenStream2, Ident)>> = (0..plan.rules() as u32).map(|r| model.carriers_of(r)).collect();
        let parents: Vec<Vec<(u32, usize)>> = (0..model.n as u32)
            .map(|a| {
                productions
                    .iter()
                    .flat_map(|&r| syms_of[r as usize].iter().enumerate().filter(|(_, s)| matches!(s, PlanSym::Nt(b) if *b == a)).map(move |(d, _)| (r, d)))
                    .collect()
            })
            .collect();
        let (first, nullable) = model.firsts();
        let follow = model.follows(&first, &nullable);
        Ok(Frames { model, schedule, runtime, nesting, productions, syms_of, carriers_of, parents, first, nullable, follow })
    }

    fn plan(&self) -> &'a MacroPlan<'g> {
        self.model.plan
    }

    /// A column's kind as the grammar's module names it, the end of input
    /// as the walk does.
    fn kind(&self, col: u32) -> TokenStream2 {
        if col == self.plan().eof_col() {
            let runtime = self.runtime;
            quote! { #runtime::source::TK_END }
        } else {
            let k = crate::descent::kind_const(col);
            quote! { super::#k }
        }
    }

    fn class(&self, a: u32) -> Class {
        self.model.class[a as usize]
    }


    /// The field a production's frame keeps a carrier at `d` in.
    fn field(&self, r: u32, d: usize) -> Ident {
        self.carriers_of[r as usize].iter().find(|(at, _, _)| *at == d).expect("a nonterminal carries its type").2.clone()
    }

    /// How many productions deep an opening reads the kinds of, past the
    /// first: each saves the walk a turn, and multiplies the code by the
    /// productions it chooses among.
    const OPEN_DEPTH: usize = 1;

    /// The frame a production opens with: nothing collected, no token yet.
    fn frame(&self, r: u32, dot: u8, start: TokenStream2, first: Option<TokenStream2>) -> TokenStream2 {
        let rid = format_ident!("P{}", r);
        let depth = self.nesting.map(|_| quote! { depth: 0, });
        let fields = self.carriers_of[r as usize]
            .iter()
            .enumerate()
            .map(|(i, (_, _, v))| match (&first, i) {
                (Some(text), 0) if self.carriers_of[r as usize][0].0 == 0 => quote! { #v: ::core::option::Option::Some(#text), },
                _ => quote! { #v: ::core::option::Option::None, },
            });
        quote! { Frame { dot: #dot, start: #start, #depth kind: FrameKind::#rid { #(#fields)* } } }
    }

    /// A production opened, as far as the kind in hand decides: its first
    /// symbol a terminal, the token is taken with the frame pushed past it;
    /// a nonterminal, the production it selects is opened in its place, as
    /// deep as [`Self::OPEN_DEPTH`]. What is left to the production's own
    /// turn is a frame at the symbol the kind in hand says nothing of.
    fn open(&self, r: u32, depth: usize) -> syn::Result<TokenStream2> {
        let syms = &self.syms_of[r as usize];
        let PlanSym::Term(col) = syms[0] else {
            let PlanSym::Nt(b) = syms[0] else { unreachable!("a production has a symbol") };
            if depth == 0 {
                let opened = self.frame(r, 0, quote! { u32::MAX }, None);
                return Ok(quote! { frames.push(#opened); });
            }
            let opened = self.frame(r, 1, quote! { u32::MAX }, None);
            // The first symbol's production is chosen here, on the same kind.
            let (by_kind, empty) = self.choose(b, &self.after(r, 0));
            if empty.is_some() {
                // What may be nothing is left to the production's own turn,
                // which has the frame's fields to put the value in.
                let opened = self.frame(r, 0, quote! { u32::MAX }, None);
                return Ok(quote! { frames.push(#opened); });
            }
            let mut chosen: Vec<(u32, Vec<TokenStream2>)> = Vec::new();
            for (col, rule) in by_kind {
                let pat = self.kind(col);
                match chosen.iter_mut().find(|(rule0, _)| *rule0 == rule) {
                    Some((_, pats)) => pats.push(pat),
                    None => chosen.push((rule, vec![pat])),
                }
            }
            let mut arms = Vec::new();
            for (rule, pats) in &chosen {
                let body = self.open(*rule, depth - 1)?;
                arms.push(quote! { #(#pats)|* => { #body } });
            }
            return Ok(quote! {
                frames.push(#opened);
                match k {
                    #(#arms)*
                    _ => return Outcome::Refused,
                }
            });
        };
        // The first symbol is a terminal, and the kind in hand is its: taken.
        let text = matches!(self.plan().term(col), ExpectedTerm::Term(Term::Payload(_)))
            .then(|| quote! { spans.get(*pos).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default() });
        let opened = self.frame(r, 1, quote! { *pos as u32 }, text);
        Ok(quote! {
            frames.push(#opened);
            *la = ::core::option::Option::None;
            *pos += 1;
        })
    }

    /// What may follow a nonterminal at `d` of production `r`: what may
    /// start the rest of it, and what may follow `r` where the rest may be
    /// nothing. The walk reduces an empty production on just that, where it
    /// stands, as its tables do in the state it stands in.
    fn after(&self, r: u32, d: usize) -> BTreeSet<u32> {
        let rest = &self.syms_of[r as usize][d + 1..];
        let (mut ctx, mut nothing) = (BTreeSet::new(), true);
        for sym in rest {
            match *sym {
                PlanSym::Term(c) => {
                    ctx.insert(c);
                    nothing = false;
                    break;
                }
                PlanSym::Nt(b) => {
                    ctx.extend(self.first[b as usize].iter().copied());
                    if !self.nullable[b as usize] {
                        nothing = false;
                        break;
                    }
                }
            }
        }
        if nothing {
            ctx.extend(self.follow[self.model.lhs(r) as usize].iter().copied());
        }
        ctx
    }

    /// The productions of `b` by the kind that starts them, and its
    /// production of no symbol with the columns it is taken on at `ctx`. A
    /// nonterminal that may be nothing only through another has no
    /// production of nothing: its productions are all told apart by what
    /// starts them.
    fn choose(&self, b: u32, ctx: &BTreeSet<u32>) -> (Vec<(u32, u32)>, Option<(Vec<u32>, u32)>) {
        let plan = self.plan();
        let mut by_kind = Vec::new();
        for col in plan.starts(b) {
            let rule = plan.predicted(Nt(b), Col(col)).expect("a start selects a production").0 as u32;
            if self.syms_of[rule as usize].is_empty() {
                continue;
            }
            by_kind.push((col, rule));
        }
        let empty = self.model.rules_of[b as usize].iter().find(|&&r| self.syms_of[r as usize].is_empty()).map(|&rule| (ctx.iter().copied().collect(), rule));
        (by_kind, empty)
    }

    /// A production of one terminal, which the walk makes as the terminal
    /// is taken.
    fn is_leaf(&self, r: u32) -> bool {
        matches!(self.syms_of[r as usize][..], [PlanSym::Term(_)])
    }

    /// A finding: a method's error, or the nesting limit's. A session says
    /// it and stops; a batch keeps the first and walks on with the
    /// production closed and nothing made, for a syntax error to take
    /// priority: `skip` is how the walk goes on past it.
    /// A finding, said by the walk's helper: a session stops at it, a
    /// batch keeps the first and the walk goes on by `skip`.
    fn finding(&self, e: TokenStream2, skip: TokenStream2) -> TokenStream2 {
        quote! {
            if Self::found(first, #e, pausing) { return Outcome::Finding; }
            #skip
        }
    }


    /// A production's close: its span, its depth, its method or the sugar's
    /// constructor over `taken` (its carriers' values, in the carriers'
    /// order), the nesting limit, and `deliver` given the value, where it
    /// began and how deep it is. `skip` is what a finding does, and what a
    /// batch with a finding already made does before any of it; the method
    /// runs before the limit is looked for, as the fold runs it.
    /// ... `skip` is what a finding does, with the frame still on the stack
    /// where `unwind` has not dropped it; `unwind` drops it after the check.
    #[allow(clippy::too_many_arguments)]
    fn close(&self, r: u32, began: TokenStream2, deep0: TokenStream2, taken: Vec<TokenStream2>, skip: TokenStream2, unwind: TokenStream2, deliver: TokenStream2, pause: TokenStream2) -> syn::Result<TokenStream2> {
        let a = self.model.lhs(r);
        let class = self.class(a);
        let value = self.model.value(r, &taken)?;
        let refused = self.finding(quote! { Error::Semantic(e) }, skip.clone());
        let bump = u32::from(self.model.is_enum(a) && class != Class::Action);
        let open_depth = self.nesting.map(|_| quote! { let deep = #deep0 + #bump; });
        let depth_check = self.nesting.map(|limit| {
            let runtime = self.runtime;
            let us = limit as usize;
            let too_deep = self.finding(quote! { Error::Syntax(#runtime::error::Error::limit(offset, "nesting", #us)) }, skip.clone());
            quote! {
                if deep > #limit {
                    let offset = spans.get(end.saturating_sub(1) as usize).map_or(input.len(), |&(from, _)| from as usize);
                    #too_deep
                }
            }
        });
        Ok(quote! {
            // A batch with a finding walks on with the production closed and nothing made.
            if !pausing && first.is_some() { #skip }
            #unwind
            let end = *pos as u32;
            let began = if #began == u32::MAX { end } else { #began };
            let span: Span = Self::span_of(spans, began, end);
            #open_depth
            let v = match #value { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { #refused } };
            #depth_check
            #deliver
            #pause
        })
    }

    /// The pause after an action's method ran: a session's step stops
    /// there, once the action's value is in its parent's frame.
    fn pause(&self, r: u32) -> TokenStream2 {
        self.model.is_commit(r).then(|| quote! { if pausing { return Outcome::Output; } }).unwrap_or_default()
    }

    /// A closed production's value into the parent's frame, the one on the
    /// stack: the field the parent names it by, where it began and how deep
    /// it is, the parent gone on to its next symbol, and whether that is the
    /// end of a production of one symbol, which follows before any token.
    /// With no frame under, the start rule's value is the root.
    fn deliver_parent(&self, r: u32) -> syn::Result<TokenStream2> {
        let a = self.model.lhs(r);
        let depth_line = self.nesting.map(|_| quote! { *depth = (*depth).max(deep); });
        let depth_pat = self.nesting.map(|_| quote! { depth, });
        let mut arms = Vec::new();
        for &(p, d) in &self.parents[a as usize] {
            let pid = format_ident!("P{}", p);
            let field = self.field(p, d);
            let n = self.syms_of[p as usize].len();
            let next = proc_macro2::Literal::u8_unsuffixed(d as u8 + 1);
            let last = n == 1 && d + 1 == n;
            // A parent that names the nonterminal more than once is told
            // apart by how far it is.
            let at = proc_macro2::Literal::u8_unsuffixed(d as u8);
            let again = self.parents[a as usize].iter().filter(|&&(q, _)| q == p).count() > 1;
            let guard = again.then(|| quote! { if *dot == #at });
            arms.push(quote! {
                ::core::option::Option::Some(Frame { dot, start, #depth_pat kind: FrameKind::#pid { #field, .. }, .. }) #guard => {
                    *dot = #next;
                    *#field = ::core::option::Option::Some(v);
                    if *start == u32::MAX { *start = began; }
                    #depth_line
                    *pending = #last;
                }
            });
        }
        let at_bottom = if a == self.model.start {
            quote! { *root = ::core::option::Option::Some(v); *pending = false; }
        } else {
            quote! { let _ = &v; ::core::unreachable!("only the start rule closes with no frame under it") }
        };
        Ok(quote! {
            match frames.last_mut() {
                #(#arms)*
                ::core::option::Option::None => { #at_bottom }
                _ => ::core::unreachable!("a value goes into a frame that names it where it stands"),
            }
        })
    }

    /// The frame of the production on the stack dropped, its parent gone on.
    fn drop_frame() -> TokenStream2 {
        quote! {
            frames.pop();
            if let ::core::option::Option::Some(p) = frames.last_mut() { p.dot += 1; }
            continue;
        }
    }

    /// The production's turn at its end, where the LR walk reduces it: on
    /// the lookahead it is reduced on, unless the walk makes it as its one
    /// symbol is taken. The frame on the stack is taken apart and the value
    /// into the parent's.
    /// The production's turn at its end, where the LR walk reduces it: on
    /// the lookahead it is reduced on, unless the walk makes it as its one
    /// symbol is taken. The frame on the stack is taken apart and the value
    /// into the parent's.
    fn close_frame(&self, r: u32) -> syn::Result<TokenStream2> {
        let rid = format_ident!("P{}", r);
        let need = match self.schedule.of(r) {
            // A rule of one symbol is made without a lookahead, and one of
            // no symbol was chosen on the lookahead already.
            Decision::Eager | Decision::Empty => TokenStream2::new(),
            Decision::Lazy(cols) => {
                let pats = cols.iter().map(|&c| self.kind(c));
                quote! {
                    let ::core::option::Option::Some(k) = *la else { return Outcome::NeedInput };
                    if !::core::matches!(k, #(#pats)|*) { return Outcome::Refused; }
                }
            }
        };
        let depth_taken = self.nesting.map(|_| quote! { depth: deep0, });
        let taken_pat = self.carriers_of[r as usize].iter().map(|(_, _, v)| quote! { #v: Some(#v), });
        let taken: Vec<TokenStream2> = self.carriers_of[r as usize].iter().map(|(_, _, v)| quote! { #v }).collect();
        let body = self.close(r, quote! { began }, quote! { deep0 }, taken, Self::pass(), TokenStream2::new(), self.deliver_parent(r)?, self.pause(r))?;
        Ok(quote! {
            #need
            let ::core::option::Option::Some(frame) = frames.pop() else { ::core::unreachable!("a frame is on the stack") };
            let Frame { dot: _, start: began, #depth_taken kind: FrameKind::#rid { #(#taken_pat)* } } = frame else { ::core::unreachable!("every symbol of a production has its value where it closes") };
            #body
        })
    }

    /// The parent's own close where a child was its last symbol, said in
    /// the child's turn with the parent's frame still on the stack: what the
    /// frame has taken out of it, the frame dropped, and the value into the
    /// grandparent's. A session's stop at the child's action comes first.
    fn close_here(&self, r: u32) -> syn::Result<TokenStream2> {
        // What the frame has is taken out of it before the frame is dropped.
        let mut takes = Vec::new();
        let mut taken = Vec::new();
        for (d, _, v) in &self.carriers_of[r as usize] {
            let t = format_ident!("t{}", d);
            takes.push(quote! { let #t = #v.take().expect("every symbol of a production has its value where it closes"); });
            taken.push(quote! { #t });
        }
        let depth = self.nesting.map(|_| quote! { let deep0 = *depth; });
        let body = self.close(r, quote! { began }, quote! { deep0 }, taken, Self::drop_frame(), quote! { frames.pop(); }, self.deliver_parent(r)?, self.pause(r))?;
        Ok(quote! {
            let began = *start;
            #depth
            #(#takes)*
            #body
        })
    }

    /// A batch's walk past a finding where no frame is to drop.
    fn pass() -> TokenStream2 {
        quote! {
            if let ::core::option::Option::Some(p) = frames.last_mut() { p.dot += 1; }
            continue;
        }
    }

    /// The parent's turn gone on past a child closed in it: the value into
    /// the parent's field, the parent's dot past the child, and its own
    /// close where the child was its last symbol.
    fn deliver_here(&self, r: u32, d: usize) -> TokenStream2 {
        let field = self.field(r, d);
        let depth = self.nesting.map(|_| quote! { *depth = (*depth).max(deep); });
        let n = self.syms_of[r as usize].len();
        let next = proc_macro2::Literal::u8_unsuffixed(d as u8 + 1);
        let last = n == 1;
        quote! {
            *#field = ::core::option::Option::Some(v);
            if *start == u32::MAX { *start = began; }
            #depth
            *dot = #next;
            *pending = #last;
        }
    }

    /// What follows an inlined child's close in its parent's turn: the
    /// parent's own close where the child was its last symbol, after the
    /// child's action's stop.
    fn then_close(&self, r: u32, d: usize) -> syn::Result<TokenStream2> {
        if d + 1 == self.syms_of[r as usize].len() { self.close_here(r) } else { Ok(TokenStream2::new()) }
    }

    /// A child of one terminal, which the walk makes as the terminal is
    /// taken: its close said in the parent's own turn, with no frame of
    /// its own.
    fn inline_child(&self, r: u32, child: u32, d: usize) -> syn::Result<TokenStream2> {
        let Some(&PlanSym::Term(col)) = self.syms_of[child as usize].first() else { unreachable!("a child inlined is one terminal") };
        let text = matches!(self.plan().term(col), ExpectedTerm::Term(Term::Payload(_)))
            .then(|| quote! { spans.get(at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default() });
        let taken: Vec<TokenStream2> = text.into_iter().collect();
        let next = proc_macro2::Literal::u8_unsuffixed(d as u8 + 1);
        let skip = quote! { *dot = #next; continue; };
        let body = self.close(child, quote! { at as u32 }, quote! { 0u32 }, taken, skip, TokenStream2::new(), self.deliver_here(r, d), self.pause(child))?;
        let then = self.then_close(r, d)?;
        Ok(quote! {
            *la = ::core::option::Option::None;
            let at = *pos;
            *pos += 1;
            #body
            #then
        })
    }

    /// A child of no symbol, which the walk makes on the lookahead that
    /// selected it: its close said in the parent's own turn, an empty span
    /// where the parent stands.
    fn inline_empty(&self, r: u32, child: u32, d: usize) -> syn::Result<TokenStream2> {
        let next = proc_macro2::Literal::u8_unsuffixed(d as u8 + 1);
        let skip = quote! { *dot = #next; continue; };
        let body = self.close(child, quote! { u32::MAX }, quote! { 0u32 }, Vec::new(), skip, TokenStream2::new(), self.deliver_here(r, d), self.pause(child))?;
        let then = self.then_close(r, d)?;
        Ok(quote! {
            #body
            #then
        })
    }

    /// The productions of `b`, each by the kinds that select it, as what the
    /// parent's turn does with it: a leaf or an empty one closed in the
    /// turn, any other opened as a frame.
    fn choose_here(&self, b: u32, ctx: &BTreeSet<u32>, r: u32, d: usize) -> syn::Result<TokenStream2> {
        let (by_kind, empty) = self.choose(b, ctx);
        let mut chosen: Vec<(u32, Vec<TokenStream2>)> = Vec::new();
        for (col, rule) in by_kind {
            let pat = self.kind(col);
            match chosen.iter_mut().find(|(rule0, _)| *rule0 == rule) {
                Some((_, pats)) => pats.push(pat),
                None => chosen.push((rule, vec![pat])),
            }
        }
        let mut arms = Vec::new();
        for (rule, pats) in &chosen {
            let body = if self.is_leaf(*rule) { self.inline_child(r, *rule, d)? } else { self.open(*rule, Self::OPEN_DEPTH)? };
            arms.push(quote! { #(#pats)|* => { #body } });
        }
        if let Some((cols, rule)) = empty {
            let pats = cols.iter().map(|&c| self.kind(c));
            let body = self.inline_empty(r, rule, d)?;
            arms.push(quote! { #(#pats)|* => { #body } });
        }
        Ok(quote! {
            match k {
                #(#arms)*
                _ => return Outcome::Refused,
            }
        })
    }

    /// The walk's turn over one production: a symbol's place, or its end.
    fn arm(&self, r: u32) -> syn::Result<TokenStream2> {
        let rid = format_ident!("P{}", r);
        let (syms, carriers) = (&self.syms_of[r as usize], &self.carriers_of[r as usize]);
        let n = syms.len();
        let depth_pat = self.nesting.map(|_| quote! { depth, });
        let pat_fields = carriers.iter().map(|(_, _, v)| quote! { #v, });
        let mut dots = Vec::new();
        for (d, sym) in syms.iter().enumerate() {
            let at = proc_macro2::Literal::u8_unsuffixed(d as u8);
            let next = proc_macro2::Literal::u8_unsuffixed(d as u8 + 1);
            match *sym {
                PlanSym::Term(col) => {
                    let pat = self.kind(col);
                    let text = matches!(self.plan().term(col), ExpectedTerm::Term(Term::Payload(_))).then(|| {
                        let v = &carriers.iter().find(|(at, _, _)| *at == d).expect("a payload carries its text").2;
                        quote! { *#v = ::core::option::Option::Some(spans.get(at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default()); }
                    });
                    // A production of one symbol is made as its symbol is
                    // taken: the walk says it in the shift's landing, its
                    // frame dropped and its value into the parent's.
                    let then = if n == 1 {
                        let text = matches!(self.plan().term(col), ExpectedTerm::Term(Term::Payload(_)))
                            .then(|| quote! { spans.get(at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default() });
                        let taken: Vec<TokenStream2> = text.into_iter().collect();
                        let body = self.close(r, quote! { at as u32 }, quote! { 0u32 }, taken, Self::drop_frame(), quote! { let _ = frames.pop(); }, self.deliver_parent(r)?, self.pause(r))?;
                        body
                    } else {
                        quote! { *dot = #next; }
                    };
                    dots.push(quote! {
                        #at => {
                            let ::core::option::Option::Some(k) = *la else { return Outcome::NeedInput };
                            if k != #pat { return Outcome::Refused; }
                            *la = ::core::option::Option::None;
                            if *start == u32::MAX { *start = *pos as u32; }
                            let at = *pos;
                            *pos += 1;
                            #text
                            #then
                        }
                    });
                }
                PlanSym::Nt(b) => {
                    let chosen = self.choose_here(b, &self.after(r, d), r, d)?;
                    dots.push(quote! {
                        #at => {
                            let ::core::option::Option::Some(k) = *la else { return Outcome::NeedInput };
                            #chosen
                        }
                    });
                }
            }
        }
        let last = proc_macro2::Literal::u8_unsuffixed(n as u8);
        let close = if n == 0 { self.close_frame(r)? } else { self.close_frame(r)? };
        dots.push(quote! { #last => { #close } });
        Ok(quote! {
            ::core::option::Option::Some(Frame { dot, start, #depth_pat kind: FrameKind::#rid { #(#pat_fields)* } }) => match *dot {
                #(#dots)*
                _ => ::core::unreachable!("a frame's dot is within its production"),
            },
        })
    }

    fn emit(&self) -> syn::Result<FramesOut> {
        let (model, runtime, nesting, productions, carriers_of) = (&self.model, self.runtime, self.nesting, &self.productions, &self.carriers_of);
        let start_ty = model.types[model.start as usize].as_ref().expect("the start is a rule");
        let grammar = model.origin[model.start as usize].0;
        let root_doc = format!("the start rule `{grammar}`'s value, `S::{start_ty}`.");
        let arms: Vec<TokenStream2> = productions.iter().map(|&r| self.arm(r)).collect::<syn::Result<Vec<_>>>()?;
        // The start rule, opened by the kind that selects its production; a
        // start rule that may be nothing is closed on the end of input.
        let (by_kind, empty) = self.choose(model.start, &BTreeSet::from([model.plan.eof_col()]));
        let mut start_arms = Vec::new();
        for (col, rule) in by_kind {
            let pat = self.kind(col);
            let opened = self.open(rule, Self::OPEN_DEPTH)?;
            start_arms.push(quote! { #pat => { #opened } });
        }
        if let Some((cols, rule)) = empty {
            let pats = cols.iter().map(|&c| self.kind(c));
            let skip = quote! { continue; };
            let deliver = quote! { *root = ::core::option::Option::Some(v); *pending = false; };
            let body = self.close(rule, quote! { u32::MAX }, quote! { 0u32 }, Vec::new(), skip, TokenStream2::new(), deliver, TokenStream2::new())?;
            start_arms.push(quote! { #(#pats)|* => { #body } });
        }
        let start_choice = quote! {
            match k {
                #(#start_arms)*
                _ => return Outcome::Refused,
            }
        };
        let kind_variants = productions.iter().map(|&r| {
            let rid = format_ident!("P{}", r);
            let fields = carriers_of[r as usize].iter().map(|(_, t, v)| quote! { #v: ::core::option::Option<#t>, });
            quote! { #rid { #(#fields)* }, }
        });
        let depth_field = nesting.map(|_| quote! { depth: u32, });
        let kinds = quote! {
            /// A production open, by the production: what its symbols
            /// have collected so far, each in its place.
            #[allow(dead_code, non_camel_case_types)]
            enum FrameKind<'i, S: Semantics<'i>> {
                #(#kind_variants)*
            }
        };
        let walk = quote! {
            /// A production open: how far it is, where its first token
            /// stood, how deep its values are, and what its symbols have
            /// collected. Nothing else: a child's value is placed here once,
            /// and the frame is dropped as its production closes.
            #[allow(dead_code)]
            struct Frame<'i, S: Semantics<'i>> {
                dot: u8,
                start: u32,
                #depth_field
                kind: FrameKind<'i, S>,
            }

            /// How a step of the walk ended.
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Outcome {
                /// The token at the position is needed to go on.
                NeedInput,
                /// A positioned action's method ran and its value is in its
                /// parent's frame: the step stopped there.
                Output,
                /// The input is accepted, at the end of it.
                Finished,
                /// The token at the position is refused.
                Refused,
                /// A method refused, or the nesting limit was passed: the
                /// finding is kept in `first`.
                Finding,
            }

            /// The descent through the productions: the frames open, the
            /// lookahead, and the first finding.
            #[allow(dead_code)]
            struct Walk<'i, 's, S: Semantics<'i>> {
                input: &'i Text,
                spans: Spans<'s>,
                frames: ::std::vec::Vec<Frame<'i, S>>,
                /// The kind looked at, `TK_END` for the end of input;
                /// nothing when the next token is needed.
                la: ::core::option::Option<u8>,
                pos: usize,
                /// The kinds given, a byte a token, for an error said cold.
                kinds: ::std::vec::Vec<u8>,
                root: ::core::option::Option<S::#start_ty>,
                first: ::core::option::Option<Error<S::Error>>,
                /// The last stop left a production of one symbol at its end,
                /// whose reduction follows before any token: a token given
                /// now would be one for a position the walk has not asked for.
                pending: bool,
            }

            #[allow(unused_variables, unused_mut, unused_assignments, dead_code, clippy::all)]
            impl<'i, 's, S: Semantics<'i>> Walk<'i, 's, S> {
                fn new(input: &'i Text, spans: &'s [(u32, u32)]) -> Self {
                    Walk {
                        input,
                        spans: Spans::Given(spans),
                        frames: ::std::vec::Vec::new(),
                        la: ::core::option::Option::None,
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                    }
                }

                fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(spans),
                        frames: ::std::vec::Vec::new(),
                        la: ::core::option::Option::None,
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                    }
                }

                fn scan(input: &'i Text) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(::std::vec::Vec::new()),
                        frames: ::std::vec::Vec::new(),
                        la: ::core::option::Option::None,
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                    }
                }

                /// Back to the start of an input: the frames dropped, their
                /// room kept, the root and the finding forgotten.
                fn clear(&mut self) {
                    self.frames.clear();
                    self.la = ::core::option::Option::None;
                    self.pos = 0;
                    self.kinds.clear();
                    self.root = ::core::option::Option::None;
                    self.first = ::core::option::Option::None;
                    self.pending = false;
                }

                fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                    self.input = input;
                    self.spans = Spans::Given(spans);
                    self.clear();
                }

                fn reset_scan(&mut self, input: &'i Text) {
                    self.input = input;
                    match &mut self.spans {
                        Spans::Grown(spans) => spans.clear(),
                        Spans::Given(_) => self.spans = Spans::Grown(::std::vec::Vec::new()),
                    }
                    self.clear();
                }

                /// A token given to the walk, its span kept for the productions over it.
                fn push_span(&mut self, span: (u32, u32)) {
                    match &mut self.spans {
                        Spans::Grown(spans) => spans.push(span),
                        Spans::Given(_) => ::core::unreachable!("a session that scans keeps its own spans"),
                    }
                }

                /// A production's span: from its first token's start to its
                /// last token's end; empty where it ends, if it had no token.
                #[inline(always)]
                fn span_of(spans: &[(u32, u32)], began: u32, end: u32) -> Span {
                    let after = if end == 0 { 0 } else { spans.get(end as usize - 1).map_or(0, |s| s.1) };
                    if began < end { Span::new(spans.get(began as usize).map_or(0, |s| s.0), after) } else { Span::new(after, after) }
                }

                /// A finding is kept: the walk's to stop at in a session
                /// (`true`), the first of a batch's where there was none
                /// before (`false`, and the walk goes on).
                #[inline(always)]
                fn found(first: &mut ::core::option::Option<Error<S::Error>>, e: Error<S::Error>, pausing: bool) -> bool {
                    if pausing {
                        *first = ::core::option::Option::Some(e);
                        return true;
                    }
                    if first.is_none() {
                        *first = ::core::option::Option::Some(e);
                    }
                    false
                }

                /// The input given, then as far as the walk goes: a token at
                /// a time for a session, which stops after each positioned
                /// action; the batch gives every token itself and goes on.
                #[inline]
                fn step(&mut self, given: Input, state: &mut S) -> Outcome {
                    match given {
                        Input::Token(k) => {
                            ::core::assert!(self.la.is_none() && !self.pending, "a token is given only once the parser has asked for input");
                            self.kinds.push(k);
                            self.la = ::core::option::Option::Some(k);
                        }
                        Input::Eof => {
                            ::core::assert!(self.la.is_none() && !self.pending, "the end of input is given only once the parser has asked for input");
                            self.la = ::core::option::Option::Some(#runtime::source::TK_END);
                        }
                        Input::Pending => {}
                    }
                    self.run(state, true)
                }

                /// The batch: every token given as the walk asks for it, and
                /// the end after them; a method's finding is kept and the
                /// walk goes on, for a syntax error to take priority. The
                /// position refused, where one is.
                fn batch(&mut self, kinds: &[u8], state: &mut S) -> ::core::result::Result<(), usize> {
                    loop {
                        // A shift asks for the next token: the batch gives it.
                        match self.run(state, false) {
                            Outcome::Finished => return ::core::result::Result::Ok(()),
                            Outcome::Refused => return ::core::result::Result::Err(self.pos),
                            Outcome::NeedInput => {
                                self.la = ::core::option::Option::Some(kinds.get(self.pos).map_or(#runtime::source::TK_END, |&k| k));
                            }
                            Outcome::Output | Outcome::Finding => ::core::unreachable!("a batch does not stop at an action"),
                        }
                    }
                }

                /// One turn of the walk from where it stands: a symbol read,
                /// a production opened, or one closed where the LR walk
                /// would reduce it, until a token is needed, an action's
                /// method ran, the input is accepted or refused, or a
                /// method refused. A session's walk stops at each action
                /// (`pausing`); the batch's goes on.
                #[inline(always)]
                fn run(&mut self, state: &mut S, pausing: bool) -> Outcome {
                    let Self { input, spans, frames, la, pos, kinds: _, root, first, pending } = self;
                    let (input, spans): (&'i Text, &[(u32, u32)]) = (*input, spans.of());
                    loop {
                        match frames.last_mut() {
                            ::core::option::Option::None => {
                                if root.is_some() {
                                    return match *la {
                                        ::core::option::Option::None => Outcome::NeedInput,
                                        ::core::option::Option::Some(#runtime::source::TK_END) => Outcome::Finished,
                                        ::core::option::Option::Some(_) => Outcome::Refused,
                                    };
                                }
                                let ::core::option::Option::Some(k) = *la else { return Outcome::NeedInput };
                                #start_choice
                            }
                            #(#arms)*
                        }
                    }
                }
            }
        };
        let parser = quote! {
            /// A parse with the semantics in progress, its caller's to
            /// keep from one token to the next: the descent through the
            /// productions, the frames open and what they have collected,
            /// and the first finding made. It holds the input and its
            /// tokens' spans; the state is given to each step, so it is the
            /// caller's to read at every stop.
            ///
            /// A step stops after each positioned action, once its method
            /// has run and its value is in its parent's frame:
            /// [`Progress::Output`] is where the state is complete up to
            /// that action, and the step after, given
            /// [`Input::Pending`], goes on from there without running
            /// it again. Every other reduction goes on inside a step.
            ///
            /// A method's error stops the parse there, as [`parse`]
            /// would have returned it, and nothing after it runs. The
            /// batch [`parse_tokens`] walks on past a finding to let a
            /// syntax error take priority; a session says the finding
            /// at once.
            ///
            /// A session made by [`new`] is given its tokens by
            /// [`advance`](Parser::advance), one call each; one made by
            /// [`scan`](Parser::scan) scans the resident input itself,
            /// a chunk at a time by the lexer's `TokenSource`, and is
            /// driven by [`advance_scan`](Parser::advance_scan) alone,
            /// which gives the walk its tokens and its end and resumes
            /// it after a stop. That is incremental scanning of a
            /// whole, resident input, not a bounded stream: the walk's
            /// tokens and the spans are kept as [`new`]'s are.
            /// [`reset_scan`](Parser::reset_scan) turns either into a
            /// scanning one; [`reset`](Parser::reset) into one given
            /// its tokens.
            ///
            /// The parser is reused by [`reset`](Parser::reset) and
            /// [`reset_scan`](Parser::reset_scan), which keep the
            /// frames' room. It keeps nothing in any storage but
            /// itself: it is a value, where the caller keeps it. The
            /// batch entry points keep their own walk, which stops at
            /// nothing; the values, the reductions and the errors are
            /// the same ones.
            pub struct Parser<'i, 's, S: Semantics<'i>> {
                walk: Walk<'i, 's, S>,
                status: Status,
                scan: ::core::option::Option<Scan<'i>>,
            }

            impl<'i, 's, S: Semantics<'i>> Parser<'i, 's, S> {
                /// A session at the start of `input`, whose tokens this
                /// lexer found at `spans`: its tokens are
                /// [`advance`](Parser::advance)'s to give, one call each.
                pub fn new(input: &'i Text, spans: &'s [(u32, u32)]) -> Parser<'i, 's, S> {
                    Parser { walk: Walk::new(input, spans), status: Status::Going, scan: ::core::option::Option::None }
                }

                /// A session at the start of `input`, whose tokens this
                /// lexer found at `spans`, the session's own as a
                /// [`new`](Parser::new) session's are its caller's: a
                /// reader that keeps the session in itself with the
                /// tokens' kinds, and holds nothing it could lend it,
                /// makes one this way. The spans are read as [`new`]'s
                /// are, and [`span_at`](Parser::span_at) reads them.
                pub fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>) -> Parser<'i, 'static, S> {
                    Parser { walk: Walk::owned(input, spans), status: Status::Going, scan: ::core::option::Option::None }
                }

                /// A session at the start of the resident `input` that
                /// scans its own tokens, a chunk at a time by the
                /// lexer's `TokenSource`, and keeps their spans as it
                /// gives them: driven by [`advance_scan`](Parser::advance_scan),
                /// which needs no [`Input`]. The input is whole and
                /// resident: this is incremental scanning of it, not
                /// a bounded stream, and the walk's tokens and the
                /// spans are kept as [`new`](Parser::new)'s are.
                pub fn scan(input: &'i Text) -> Parser<'i, 's, S> {
                    Parser { walk: Walk::scan(input), status: Status::Going, scan: ::core::option::Option::Some(Scan::new(input)) }
                }

                /// Back to the start of another input, to parse it
                /// with the same session given its tokens: the frames
                /// are dropped, their room kept, a finding or a root not
                /// taken forgotten, and a scanner the session had is dropped.
                pub fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                    self.walk.reset(input, spans);
                    self.status = Status::Going;
                    self.scan = ::core::option::Option::None;
                }

                /// Back to the start of another resident input, to be
                /// scanned by the same session: the scanner, the
                /// chunk's buffers, the frames and their room are
                /// kept, the values on them dropped, a finding or a
                /// root not taken forgotten. A session given its
                /// tokens becomes one that scans.
                pub fn reset_scan(&mut self, input: &'i Text) {
                    self.walk.reset_scan(input);
                    self.status = Status::Going;
                    match &mut self.scan {
                        ::core::option::Option::Some(scan) => scan.reset(input),
                        ::core::option::Option::None => self.scan = ::core::option::Option::Some(Scan::new(input)),
                    }
                }

                /// Where the parser is: the index, among the tokens it
                /// has been given, of the one it looks at, which moves
                /// on by one with every shift. The token to give next
                /// is `kinds[position()]`, or the end of input past
                /// the last.
                #[inline(always)]
                pub fn position(&self) -> usize {
                    self.walk.pos
                }

                /// The span of the token at `pos`, as the session holds
                /// it: its start and end in the input, [`new`](Parser::new)'s
                /// as the caller gave them and [`owned`](Parser::owned)'s
                /// as the session keeps them. `None` past the last.
                #[inline(always)]
                pub fn span_at(&self, pos: usize) -> ::core::option::Option<(u32, u32)> {
                    self.walk.spans.of().get(pos).copied()
                }

                /// Takes `input` for the token at
                /// [`position`](Parser::position) and goes on until the
                /// parse has one thing to say, each reduction's method
                /// run over `state` as it reduces:
                ///
                /// * [`Progress::NeedInput`]: the token given was
                ///   shifted, or there was none to give and none kept:
                ///   the token at `position` is needed to go on.
                /// * [`Progress::Output`]: a positioned action's method
                ///   ran, its value in its parent's frame.
                ///   [`Input::Pending`] goes on from there.
                /// * [`Progress::Finished`]: the input is accepted;
                ///   the root is [`take_root`](Parser::take_root)'s.
                /// * [`Progress::Error`]: a method refused, or the
                ///   token at `position` is refused; the error is
                ///   [`error`](Parser::error)'s to observe and
                ///   [`take_error`](Parser::take_error)'s to take.
                ///
                /// A token or the end of input is taken only when the
                /// parse has asked for input, nothing being kept: given
                /// otherwise, this panics. Once the parse is finished
                /// or has refused, it takes nothing and says
                /// [`Progress::Finished`] or [`Progress::Error`] again.
                pub fn advance(&mut self, input: Input, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    match self.walk.step(input, state) {
                        Outcome::NeedInput => Progress::NeedInput,
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            // The walk's refusal, said over the tokens it was given as the batch says one.
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                    }
                }

                /// One step over the resident input, [`advance`](Parser::advance)
                /// with the input given for the caller: the scanner's
                /// next token, a chunk at a time, the end of input once
                /// the last is given, and [`Input::Pending`] after an
                /// [`Progress::Output`]. What it says is
                /// [`advance`](Parser::advance)'s: a stop after a
                /// positioned action, the end, or an error, which the
                /// scanner's own is too: a token the lexer refused, or
                /// a mode the input ended inside, said once the tokens
                /// before it were given, so that the actions over them
                /// were run and are not run again. [`Progress::NeedInput`]
                /// is never said: the walk asks for a token only where
                /// there is one to give.
                ///
                /// # Panics
                /// If the session was made by [`new`](Parser::new) or
                /// [`reset`](Parser::reset), which give it its tokens
                /// instead: [`scan`](Parser::scan) or
                /// [`reset_scan`](Parser::reset_scan) make one that
                /// scans.
                pub fn advance_scan(&mut self, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    loop {
                        let input = {
                            let Self { scan, walk, status, .. } = self;
                            let scan = scan.as_mut().expect("a session made by `new` is given its tokens; `scan` makes one that scans its own");
                            if ::core::mem::take(&mut scan.paused) {
                                Input::Pending
                            } else {
                                match scan.next(walk) {
                                    ::core::result::Result::Ok(input) => input,
                                    ::core::result::Result::Err(e) => {
                                        *status = Status::Refused;
                                        walk.first = ::core::option::Option::Some(e);
                                        return Progress::Error;
                                    }
                                }
                            }
                        };
                        let said = self.advance(input, state);
                        if let Progress::Output = said {
                            if let ::core::option::Option::Some(scan) = &mut self.scan {
                                scan.paused = true;
                            }
                        }
                        if let Progress::NeedInput = said {
                            continue;
                        }
                        return said;
                    }
                }

                /// The start rule's value, the input being accepted, taken
                /// once after [`Progress::Finished`]:
                #[doc = #root_doc]
                ///
                /// # Panics
                /// If the input is not accepted, or the root was
                /// taken.
                pub fn take_root(&mut self) -> S::#start_ty {
                    ::core::assert!(::core::matches!(self.status, Status::Finished), "the root is taken after `Progress::Finished`");
                    self.walk.root.take().expect("the root was taken")
                }

                /// The error the parse ended in, while it is kept here:
                /// nothing while the parse goes on, and after the error
                /// was taken.
                pub fn error(&self) -> ::core::option::Option<&Error<S::Error>> {
                    self.walk.first.as_ref()
                }

                /// Takes the error the parse ended in: a method's, or
                /// the grammar's. Said again by `advance` until
                /// [`reset`](Parser::reset), but taken once.
                ///
                /// # Panics
                /// If the parse has not ended in an error, or the
                /// error was taken.
                pub fn take_error(&mut self) -> Error<S::Error> {
                    ::core::assert!(::core::matches!(self.status, Status::Refused), "an error is taken after `Progress::Error`");
                    self.walk.first.take().expect("the error was taken")
                }
            }
        };
        let batch = quote! {
            /// [`parse_tokens`] by the descent through the productions:
            /// the same semantics as the LR tier's batch, each method
            /// where the walk would make its reduction, with no pause at
            /// an action and no resumable step between the tokens. A
            /// syntax error takes priority over a method's finding made
            /// before it; no other method runs after a finding.
            #[doc(hidden)]
            pub fn __parso_parse_tokens_frames<'i, S>(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
                state: &mut S,
            ) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
            where
                S: Semantics<'i>,
            {
                ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                let mut walk = Walk::new(input, spans);
                if let ::core::result::Result::Err(pos) = walk.batch(kinds, state) {
                    return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, super::__parso_error(kinds, pos)));
                }
                match walk.first.take() {
                    ::core::option::Option::Some(e) => ::core::result::Result::Err(e),
                    ::core::option::Option::None => ::core::result::Result::Ok(walk.root.take().expect("the root was made")),
                }
            }
        };
        Ok(FramesOut { kinds, walk, parser, batch, regions: false })
    }
}

/// ---- the commit regions ----------------------------------------------
///
/// Where `output` names the methods a session stops after, the descent is
/// written in regions: from one stop to the next, the productions that
/// hold no stop are run in one straight walk with what they collect in
/// locals, and only a production still open at a stop is kept on the
/// stack, a continuation. The walk stops for a token where it must look at
/// one and resumes there by a dot into the region; a token at a time is
/// the same walk as the whole input in one go, and a scanning session,
/// which has the tokens, runs a region through without stopping.

/// Where an inlined production's value goes when it is complete.
#[derive(Clone)]
enum Ret {
    /// Into its parent's carrier at `e`, and the parent goes on from `e + 1`.
    Parent { e: usize },
    /// Into the entry production's continuation at `e`: its method is a
    /// commit, and the walk stops there.
    Commit { e: usize },
    /// The start rule, crossing no stop: its value is the root.
    Root,
    /// A recursive production of a loop: once its last symbol, the looped
    /// nonterminal, is reached, its carriers go to the loop's accumulation
    /// and the nonterminal is chosen again.
    Loop { site: usize },
    /// A base production of a loop: its value starts the fold.
    Base { site: usize },
}

/// A production inlined in a region, open while the walk is in it: its
/// carriers and its start are the region's locals, named by `prefix`.
#[derive(Clone)]
struct Inst {
    prod: u32,
    prefix: Ident,
    ret: Ret,
}

/// A loop: a nonterminal that reaches itself through last positions only.
/// Its recursive productions' carriers pile up in `acc`, and the base
/// production's value is folded through them from the last.
struct Site {
    acc: Ident,
    /// The component the looped nonterminal is of.
    component: usize,
    /// The dot of the arm that chooses the members' productions again.
    choose: u8,
    members: Vec<u32>,
    recursive: Vec<u32>,
    /// The production the looped nonterminal stands in, and where.
    parent_q: u32,
    parent_e: usize,
}

/// What is to be written: an arm reached with a lookahead in hand.
enum Work {
    /// The walk from a position of a production.
    Pos { id: u8, insts: Vec<Inst>, q: u32, e: usize },
    /// A loop's choice, made again with a lookahead in hand.
    Choose { id: u8, insts: Vec<Inst>, site: usize },
}

/// The strongly connected components of a graph over dense indices, and
/// whether each holds a path back into itself.
fn components(edges: &[Vec<usize>]) -> (Vec<usize>, Vec<bool>) {
    let n = edges.len();
    let mut scc = vec![usize::MAX; n];
    let mut loops = Vec::new();
    // Kosaraju: the order of a first pass, the components of the reverse.
    let mut seen = vec![false; n];
    let mut order = Vec::new();
    fn visit(a: usize, edges: &[Vec<usize>], seen: &mut [bool], order: &mut Vec<usize>) {
        if seen[a] {
            return;
        }
        seen[a] = true;
        for &b in &edges[a] {
            visit(b, edges, seen, order);
        }
        order.push(a);
    }
    for a in 0..n {
        visit(a, edges, &mut seen, &mut order);
    }
    let mut reverse: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (a, to) in edges.iter().enumerate() {
        for &b in to {
            reverse[b].push(a);
        }
    }
    for &a in order.iter().rev() {
        if scc[a] != usize::MAX {
            continue;
        }
        let id = loops.len();
        let mut stack = vec![a];
        while let Some(x) = stack.pop() {
            if scc[x] != usize::MAX {
                continue;
            }
            scc[x] = id;
            for &b in &reverse[x] {
                stack.push(b);
            }
        }
        // A component loops where a member reaches itself: by an edge of
        // its own, or round through another member.
        let looped = (0..n).filter(|&x| scc[x] == id).any(|x| edges[x].contains(&x) || round(x, edges, id, &scc));
        loops.push(looped);
    }
    (scc, loops)
}

/// Whether a member reaches itself round through another member of its
/// component, not by an edge of its own.
fn round(from: usize, edges: &[Vec<usize>], id: usize, scc: &[usize]) -> bool {
    let mut seen = vec![false; edges.len()];
    let mut stack: Vec<usize> = edges[from].iter().copied().filter(|&b| b != from).collect();
    while let Some(x) = stack.pop() {
        if x == from {
            return true;
        }
        if seen[x] || scc[x] != id {
            continue;
        }
        seen[x] = true;
        stack.extend(&edges[x]);
    }
    false
}

/// What an arm binds at its top: the locals it names, each once.
struct Bindings {
    prelude: TokenStream2,
    bound: BTreeSet<String>,
}

impl Bindings {
    fn new() -> Bindings {
        Bindings { prelude: TokenStream2::new(), bound: BTreeSet::new() }
    }
}

struct Regions<'a, 'm, 'g> {
    model: &'a Model<'m, 'g>,
    schedule: &'a Schedule,
    runtime: &'a TokenStream2,
    nesting: Option<u32>,
    productions: Vec<u32>,
    syms_of: Vec<Vec<PlanSym>>,
    carriers_of: Vec<Vec<(usize, TokenStream2, Ident)>>,
    /// Whether a production's method is a commit.
    commit: Vec<bool>,
    /// Whether a commit is made inside a production before it is complete.
    crossing: Vec<bool>,
    /// The regions' entries: the start's choice first, then a production
    /// that crosses commits at `0` and after each child a commit is made
    /// in. Such a production is a continuation, and the walk comes back to
    /// it at one of these positions.
    entries: Vec<(u32, usize)>,
    first: Vec<BTreeSet<u32>>,
    nullable: Vec<bool>,
    follow: Vec<BTreeSet<u32>>,
    /// The component of each nonterminal a region inlines, and whether it loops.
    scc: Vec<usize>,
    loops: Vec<bool>,
    // What the entry being written collects: its locals' names, their
    // declarations and their initial values.
    names: Vec<TokenStream2>,
    locals: Vec<TokenStream2>,
    inits: Vec<TokenStream2>,
    work: Vec<Work>,
    next_id: u8,
    prefix: usize,
    sites: Vec<Site>,
    /// The entry being written.
    entry: (u32, usize),
    /// The inlined production being stepped, whose places are the walk's.
    inner: Inst,
}

impl<'a, 'm, 'g> Regions<'a, 'm, 'g> {
    /// The regions of a grammar one token decides, or why it has none: a
    /// loop that recurses anywhere but in its last position, or whose
    /// recursive productions carry different things.
    fn new(model: &'a Model<'m, 'g>, schedule: &'a Schedule, runtime: &'a TokenStream2, nesting: Option<u32>) -> Result<Regions<'a, 'm, 'g>, String> {
        let plan = model.plan;
        let productions: Vec<u32> = (1..plan.rules() as u32).filter(|&r| !model.is_next(r)).collect();
        let syms_of: Vec<Vec<PlanSym>> = (0..plan.rules() as u32).map(|r| model.syms(r)).collect();
        let carriers_of: Vec<Vec<(usize, TokenStream2, Ident)>> = (0..plan.rules() as u32).map(|r| model.carriers_of(r)).collect();
        let commit: Vec<bool> = (0..plan.rules()).map(|r| r > 0 && model.is_commit(r as u32)).collect();
        // What nonterminal reaches a commit before it is complete.
        let n = model.n;
        let mut reaches = vec![false; n];
        loop {
            let mut changed = false;
            for &r in &productions {
                let a = model.lhs(r) as usize;
                if !reaches[a] && (commit[r as usize] || syms_of[r as usize].iter().any(|s| matches!(s, PlanSym::Nt(c) if reaches[*c as usize]))) {
                    reaches[a] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let crossing: Vec<bool> = (0..plan.rules() as u32).map(|r| syms_of[r as usize].iter().any(|s| matches!(s, PlanSym::Nt(c) if reaches[*c as usize]))).collect();
        let boundary = |c: u32| model.rules_of[c as usize].iter().any(|&r| crossing[r as usize] || commit[r as usize]);
        let mut entries = vec![(model.start, 0usize)];
        for &p in &productions {
            if !crossing[p as usize] {
                continue;
            }
            entries.push((p, 0));
            for (d, sym) in syms_of[p as usize].iter().enumerate() {
                if let PlanSym::Nt(c) = sym && boundary(*c) {
                    entries.push((p, d + 1));
                }
            }
        }
        // The components of the nonterminals a region inlines: every
        // production of them holds no commit.
        let inlinable: Vec<bool> = (0..n).map(|a| model.rules_of[a].iter().all(|&r| !crossing[r as usize])).collect();
        let edges: Vec<Vec<usize>> = (0..n)
            .map(|a| {
                if !inlinable[a] {
                    return Vec::new();
                }
                let mut out = Vec::new();
                for &r in &model.rules_of[a] {
                    for sym in &syms_of[r as usize] {
                        if let PlanSym::Nt(c) = sym && inlinable[*c as usize] && !out.contains(&(*c as usize)) {
                            out.push(*c as usize);
                        }
                    }
                }
                out
            })
            .collect();
        let (scc, loops) = components(&edges);
        for a in 0..n {
            if !inlinable[a] || !loops[scc[a]] {
                continue;
            }
            let mut shapes: Vec<String> = Vec::new();
            for m in (0..n).filter(|&c| scc[c] == scc[a]) {
                for &r in &model.rules_of[m] {
                    let last = syms_of[r as usize].len().checked_sub(1);
                    let recurs = last.is_some_and(|d| matches!(syms_of[r as usize][d], PlanSym::Nt(c) if scc[c as usize] == scc[a]));
                    for sym in syms_of[r as usize].iter() {
                        if let PlanSym::Nt(c) = sym && scc[*c as usize] == scc[a] && !recurs {
                            return Err(format!(
                                "`{}` recurses other than in the last position of a production, which a region's locals cannot follow",
                                plan.nonterminals()[a]
                            ));
                        }
                    }
                    if recurs {
                        let shape = carriers_of[r as usize].iter().filter(|(d, _, _)| Some(*d) != last).map(|(_, t, _)| t.to_string()).collect::<Vec<_>>();
                        let shape = format!("{shape:?}");
                        if !shapes.contains(&shape) {
                            shapes.push(shape);
                        }
                    }
                }
            }
            if shapes.len() > 1 {
                return Err(format!(
                    "the productions of `{}` that recurse carry different things, which one loop cannot accumulate",
                    plan.nonterminals()[a]
                ));
            }
        }
        let (first, nullable) = model.firsts();
        let follow = model.follows(&first, &nullable);
        Ok(Regions {
            model, schedule, runtime, nesting, productions, syms_of, carriers_of, commit, crossing, entries, first, nullable, follow, scc, loops,
            names: Vec::new(), locals: Vec::new(), inits: Vec::new(), work: Vec::new(), next_id: 0, prefix: 0, sites: Vec::new(), entry: (0, 0),
            inner: Inst { prod: 0, prefix: format_ident!("i0"), ret: Ret::Root },
        })
    }

    /// A column's kind as the grammar's module names it, the end of input
    /// as the walk does.
    fn kind(&self, col: u32) -> TokenStream2 {
        if col == self.model.plan.eof_col() {
            let runtime = self.runtime;
            quote! { #runtime::source::TK_END }
        } else {
            let k = crate::descent::kind_const(col);
            quote! { super::#k }
        }
    }

    /// What may follow a nonterminal at `d` of production `r`: what may
    /// start the rest of it, and what may follow `r` where the rest may be
    /// nothing. An empty production is taken on just that, where it stands,
    /// as the walk's tables take it in the state it stands in.
    fn after(&self, r: u32, d: usize) -> BTreeSet<u32> {
        let rest = &self.syms_of[r as usize][d + 1..];
        let (mut ctx, mut nothing) = (BTreeSet::new(), true);
        for sym in rest {
            match *sym {
                PlanSym::Term(c) => {
                    ctx.insert(c);
                    nothing = false;
                    break;
                }
                PlanSym::Nt(b) => {
                    ctx.extend(self.first[b as usize].iter().copied());
                    if !self.nullable[b as usize] {
                        nothing = false;
                        break;
                    }
                }
            }
        }
        if nothing {
            ctx.extend(self.follow[self.model.lhs(r) as usize].iter().copied());
        }
        ctx
    }

    /// The productions of `b` by the kind that starts them, and its
    /// production of no symbol with the kinds it is taken on at `ctx`.
    fn by_kind(&self, b: u32, ctx: &BTreeSet<u32>) -> (Vec<(u32, Vec<TokenStream2>)>, Option<(Vec<TokenStream2>, u32)>) {
        let plan = self.model.plan;
        let mut chosen: Vec<(u32, Vec<TokenStream2>)> = Vec::new();
        for col in plan.starts(b) {
            let rule = plan.predicted(Nt(b), Col(col)).expect("a start selects a production").0 as u32;
            if self.syms_of[rule as usize].is_empty() {
                continue;
            }
            let pat = self.kind(col);
            match chosen.iter_mut().find(|(rule0, _)| *rule0 == rule) {
                Some((_, pats)) => pats.push(pat),
                None => chosen.push((rule, vec![pat])),
            }
        }
        let empty = self.model.rules_of[b as usize].iter().find(|&&r| self.syms_of[r as usize].is_empty()).map(|&rule| (ctx.iter().map(|&c| self.kind(c)).collect(), rule));
        (chosen, empty)
    }

    /// The nonterminal `b` named where the walk is, the lookahead in hand:
    /// its production chosen by the kind, a crossing one pushed as a
    /// continuation and the region yielded, any other inlined with the
    /// return `ret` says of it.
    fn open(&mut self, code: &mut TokenStream2, b: u32, ctx: BTreeSet<u32>, bnd: &mut Bindings, insts: &mut Vec<Inst>, ret: &dyn Fn(u32) -> Ret) -> syn::Result<()> {
        let (by_kind, empty) = self.by_kind(b, &ctx);
        let mut arms = Vec::new();
        for (rule, pats) in by_kind.into_iter().chain(empty.map(|(pats, rule)| (rule, pats))) {
            let body = self.enter(rule, bnd, insts, ret)?;
            arms.push(quote! { #(#pats)|* => { #body } });
        }
        code.extend(quote! {
            match k {
                #(#arms)*
                _ => return Outcome::Refused,
            }
        });
        Ok(())
    }

    /// The production `rule` of a nonterminal named where the walk is: a
    /// continuation pushed where it crosses commits, the region yielded for
    /// the one that resumes it; else inlined, the walk stepping it at once.
    fn enter(&mut self, rule: u32, bnd: &mut Bindings, insts: &mut Vec<Inst>, ret: &dyn Fn(u32) -> Ret) -> syn::Result<TokenStream2> {
        if self.crossing[rule as usize] {
            let cid = format_ident!("C{}", rule);
            let depth = self.nesting.map(|_| quote! { depth: 0u32, });
            let fields = self.carriers_of[rule as usize].iter().map(|(_, _, v)| quote! { #v: ::core::option::Option::None, });
            return Ok(quote! {
                conts.push(Cont::#cid { dot: 0u8, start: u32::MAX, #depth #(#fields)* });
                return Outcome::Yield;
            });
        }
        self.prefix += 1;
        let prefix = format_ident!("i{}", self.prefix);
        let reset = self.register(rule, &prefix);
        let mut inner = reset;
        insts.push(Inst { prod: rule, prefix: prefix.clone(), ret: ret(rule) });
        self.step(&mut inner, bnd, insts, rule, 0, true)?;
        // Completed inline, the production's instance was taken as it
        // closed; open still, it is dropped here, the walk back in its parent.
        if insts.last().is_some_and(|i| i.prefix == prefix) {
            insts.pop();
        }
        Ok(inner)
    }

    /// Whether a position of a production is a region's entry.
    fn is_entry(&self, p: u32, e: usize) -> bool {
        self.entries.contains(&(p, e))
    }

    /// An inlined production's locals: its start, its depth and its
    /// carriers. The region's state holds them; what is returned sets them
    /// as the production is entered, a frame opened: a loop's productions
    /// are entered again and again, and each turn starts afresh.
    fn register(&mut self, r: u32, prefix: &Ident) -> TokenStream2 {
        let start = format_ident!("{}s", prefix);
        self.names.push(quote! { #start, });
        self.locals.push(quote! { #start: u32, });
        self.inits.push(quote! { #start: u32::MAX, });
        let mut reset = quote! { *#start = u32::MAX; };
        if self.nesting.is_some() {
            let depth = format_ident!("{}d", prefix);
            self.names.push(quote! { #depth, });
            self.locals.push(quote! { #depth: u32, });
            self.inits.push(quote! { #depth: 0u32, });
            reset.extend(quote! { *#depth = 0u32; });
        }
        for (d, t, _) in &self.carriers_of[r as usize] {
            let v = format_ident!("{}v{d}", prefix);
            self.names.push(quote! { #v, });
            self.locals.push(quote! { #v: ::core::option::Option<#t>, });
            self.inits.push(quote! { #v: ::core::option::Option::None, });
            reset.extend(quote! { *#v = ::core::option::Option::None; });
        }
        reset
    }

    /// An inlined production's start, depth and carriers as places: the
    /// locals, by name.
    fn places(&self, inst: &Inst, q: u32) -> (Ident, Option<Ident>, Vec<Ident>) {
        let began = format_ident!("{}s", inst.prefix);
        let depth = self.nesting.map(|_| format_ident!("{}d", inst.prefix));
        let carriers = self.carriers_of[q as usize].iter().map(|(d, _, _)| format_ident!("{}v{d}", inst.prefix)).collect();
        (began, depth, carriers)
    }

    /// The entry production's dot, start, depth and carriers as places,
    /// bound at the arm's top in its continuation on the stack: the arm
    /// reads and writes them there, the production open across the arm.
    fn entry_places(&self, b: &mut Bindings, q: u32) -> (Ident, Option<Ident>, Vec<Ident>) {
        let cid = format_ident!("C{}", q);
        let began = format_ident!("began");
        let depth = self.nesting.map(|_| format_ident!("deep0"));
        let carriers: Vec<Ident> = self.carriers_of[q as usize].iter().map(|(d, _, _)| format_ident!("v{d}")).collect();
        if b.bound.insert(format!("{q}:entry")) {
            let pats: Vec<TokenStream2> = std::iter::once(quote! { dot, }).chain(std::iter::once(quote! { start: began, })).chain(depth.iter().map(|d| quote! { depth: #d, })).chain(carriers.iter().map(|v| quote! { #v, })).collect();
            let names: Vec<TokenStream2> = std::iter::once(quote! { dot }).chain(std::iter::once(quote! { began })).chain(depth.iter().map(|d| quote! { #d })).chain(carriers.iter().map(|v| quote! { #v })).collect();
            b.prelude.extend(quote! {
                let (#(#names),*) = match conts.last_mut() {
                    ::core::option::Option::Some(Cont::#cid { #(#pats)* .. }) => (#(#names),*),
                    _ => ::core::unreachable!("the entry production's continuation is on the stack"),
                };
            });
        }
        (began, depth, carriers)
    }

    /// The entry production's fields taken out of its continuation into
    /// owned locals of the same names, before the continuation is dropped.
    fn entry_takes(&self, q: u32) -> TokenStream2 {
        let depth = self.nesting.map(|_| quote! { let deep0 = *deep0; });
        let carriers: Vec<TokenStream2> = self.carriers_of[q as usize].iter().map(|(d, _, _)| {
            let v = format_ident!("v{d}");
            quote! { let #v = #v.take(); }
        }).collect();
        quote! { let began = *began; #depth #(#carriers)* }
    }

    /// The production the walk is in: the entry production's, whose
    /// carriers are in its continuation, or an inlined one's, whose are
    /// locals: where it began, its depth and its carriers as places.
    fn context(&self, b: &mut Bindings, insts: &[Inst], q: u32) -> (TokenStream2, TokenStream2, Vec<TokenStream2>) {
        let (began, depth, carriers) = match insts.last() {
            ::core::option::Option::Some(inst) => self.places(inst, q),
            ::core::option::Option::None => self.entry_places(b, q),
        };
        (quote! { *#began }, depth.map(|d| quote! { *#d }).unwrap_or_else(|| quote! { 0u32 }), carriers.iter().map(|v| quote! { *#v }).collect())
    }

    /// A loop's accumulation: where each recursive production's start,
    /// depth, which production it is and carriers are kept until the base
    /// is found.
    fn register_site(&mut self, component: usize, parent_q: u32, parent_e: usize, members: &[u32], recursive: Vec<u32>) -> usize {
        let acc = format_ident!("a{}", self.sites.len());
        let mut fields: Vec<TokenStream2> = vec![quote! { u32 }];
        if self.nesting.is_some() {
            fields.push(quote! { u32 });
        }
        if recursive.len() > 1 {
            fields.push(quote! { u8 });
        }
        if let Some(&r) = recursive.first() {
            let last = self.syms_of[r as usize].len() - 1;
            for (d, t, _) in &self.carriers_of[r as usize] {
                if *d != last {
                    fields.push(t.clone());
                }
            }
        }
        let elem = Model::tuple(fields);
        self.names.push(quote! { #acc, });
        self.locals.push(quote! { #acc: ::std::vec::Vec<#elem>, });
        self.inits.push(quote! { #acc: ::std::vec::Vec::new(), });
        self.sites.push(Site { acc, component, choose: 0, members: members.to_vec(), recursive, parent_q, parent_e });
        self.sites.len() - 1
    }

    /// The walk must look at a token before it goes on from here: the
    /// position is written as an arm of its own, reached by its dot.
    fn enqueue(&mut self, insts: &[Inst], q: u32, e: usize) -> TokenStream2 {
        self.next_id += 1;
        let id = self.next_id;
        self.work.push(Work::Pos { id, insts: insts.to_vec(), q, e });
        quote! { *rdot = #id; continue; }
    }

    /// The walk from a position of a production, the lookahead `k` in hand
    /// and current until a shift: as far as it goes before it must look
    /// again. `k_fresh` says whether `k` is the token at the position;
    /// after a shift it is not, and the next step is an arm of its own.
    fn step(&mut self, code: &mut TokenStream2, b: &mut Bindings, insts: &mut Vec<Inst>, q: u32, e: usize, k_fresh: bool) -> syn::Result<()> {
        if let ::core::option::Option::Some(inst) = insts.last() {
            self.inner = inst.clone();
        }
        let n = self.syms_of[q as usize].len();
        if e == n {
            return self.complete(code, b, insts, q, k_fresh);
        }
        match self.syms_of[q as usize][e] {
            PlanSym::Term(col) => {
                if !k_fresh {
                    let go = self.enqueue(insts, q, e);
                    code.extend(go);
                    return Ok(());
                }
                let pat = self.kind(col);
                let (began, _, carriers) = self.context(b, insts, q);
                // Given one at a time, the kind is in the walk's buffer
                // already; fed by a slice, it is kept as the walk takes it,
                // with its span where the walk keeps its own.
                let mut body = quote! {
                    if k != #pat { return Outcome::Refused; }
                    *pos += 1;
                    let at = *pos - 1;
                    if let Src::Kinds { chunk_spans, base, .. } = src {
                        kinds.push(k);
                        if !chunk_spans.is_empty() {
                            match spans {
                                Spans::Grown(grown) => grown.push(chunk_spans[at - base]),
                                Spans::Given(_) => ::core::unreachable!("a session that scans keeps its own spans"),
                            }
                        }
                    }
                    if let ::core::option::Option::Some(told) = *told {
                        told(&mut *state, k, spans.of()[at].0);
                    }
                };
                if matches!(self.model.plan.term(col), ExpectedTerm::Term(Term::Payload(_))) {
                    // The text's carrier: a payload's position, among the production's carriers.
                    let v = &carriers[self.carriers_of[q as usize].iter().position(|(d, _, _)| *d == e).expect("a payload carries its text")];
                    body.extend(quote! {
                        #v = ::core::option::Option::Some(spans.of().get(at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default());
                    });
                }
                body.extend(quote! {
                    if #began == u32::MAX { #began = at as u32; }
                });
                code.extend(body);
                if e + 1 == n && matches!(self.schedule.of(q), Decision::Eager) {
                    return self.complete(code, b, insts, q, false);
                }
                let go = self.enqueue(insts, q, e + 1);
                code.extend(go);
                Ok(())
            }
            PlanSym::Nt(x) => {
                if !k_fresh {
                    let go = self.enqueue(insts, q, e);
                    code.extend(go);
                    return Ok(());
                }
                if self.loops[self.scc[x as usize]] {
                    // A recursive production of the loop, its last symbol the
                    // looped nonterminal: the carriers pile up, and the choice
                    // is made again by the same arm.
                    let again = match insts.last() {
                        ::core::option::Option::Some(inst) => match inst.ret {
                            Ret::Loop { site } if self.sites[site].component == self.scc[x as usize] && e + 1 == n => ::core::option::Option::Some(site),
                            _ => ::core::option::Option::None,
                        },
                        ::core::option::Option::None => ::core::option::Option::None,
                    };
                    if let ::core::option::Option::Some(site) = again {
                        return self.pile_up(code, q, site);
                    }
                    // A loop entered from outside: the members' productions
                    // are chosen again and again by one dot.
                    let members: Vec<u32> = (0..self.model.n as u32).filter(|&c| self.scc[c as usize] == self.scc[x as usize]).collect();
                    let mut recursive = Vec::new();
                    for &m in &members {
                        for &r in &self.model.rules_of[m as usize] {
                            if self.syms_of[r as usize].last().is_some_and(|s| matches!(s, PlanSym::Nt(c) if self.scc[*c as usize] == self.scc[x as usize])) {
                                recursive.push(r);
                            }
                        }
                    }
                    let site = self.register_site(self.scc[x as usize], q, e, &members, recursive);
                    self.next_id += 1;
                    let choose = self.next_id;
                    self.sites[site].choose = choose;
                    self.work.push(Work::Choose { id: choose, insts: insts.to_vec(), site });
                    let acc = self.sites[site].acc.clone();
                    code.extend(quote! {
                        #acc.clear();
                        *rdot = #choose;
                        continue;
                    });
                    return Ok(());
                }
                let commit = self.commit.clone();
                let ctx = self.after(q, e);
                self.open(code, x, ctx, b, insts, &|rule| if commit[rule as usize] { Ret::Commit { e } } else { Ret::Parent { e } })
            }
        }
    }

    /// A loop's choice, with a lookahead in hand: a recursive production's
    /// carriers pile up and the choice is made again; a base production's
    /// value is folded through them.
    fn choose(&mut self, code: &mut TokenStream2, b: &mut Bindings, insts: &mut Vec<Inst>, site: usize) -> syn::Result<()> {
        let mut arms = Vec::new();
        let (members, recursive, parent_q, parent_e) = (self.sites[site].members.clone(), self.sites[site].recursive.clone(), self.sites[site].parent_q, self.sites[site].parent_e);
        let ctx = self.after(parent_q, parent_e);
        for &m in &members {
            let (by_kind, empty) = self.by_kind(m, &ctx);
            for (rule, pats) in by_kind.into_iter().chain(empty.map(|(pats, rule)| (rule, pats))) {
                let ret = if recursive.contains(&rule) { Ret::Loop { site } } else { Ret::Base { site } };
                self.prefix += 1;
                let prefix = format_ident!("i{}", self.prefix);
                let reset = self.register(rule, &prefix);
                let mut inner = reset;
                let mut at = insts.clone();
                at.push(Inst { prod: rule, prefix: prefix.clone(), ret });
                self.step(&mut inner, b, &mut at, rule, 0, true)?;
                arms.push(quote! { #(#pats)|* => { #inner } });
            }
        }
        code.extend(quote! {
            match k {
                #(#arms)*
                _ => return Outcome::Refused,
            }
        });
        Ok(())
    }

    /// A production complete where the LR walk reduces it: on the lookahead
    /// it is reduced on, where the tables say so.
    fn complete(&mut self, code: &mut TokenStream2, b: &mut Bindings, insts: &mut Vec<Inst>, q: u32, k_fresh: bool) -> syn::Result<()> {
        let n = self.syms_of[q as usize].len();
        let guard = match self.schedule.of(q) {
            Decision::Eager | Decision::Empty => TokenStream2::new(),
            Decision::Lazy(cols) => {
                if !k_fresh {
                    let go = self.enqueue(insts, q, n);
                    code.extend(go);
                    return Ok(());
                }
                let pats = cols.iter().map(|&c| self.kind(c));
                quote! { if !::core::matches!(k, #(#pats)|*) { return Outcome::Refused; } }
            }
        };
        match insts.pop() {
            ::core::option::Option::None => self.complete_entry(code, b, q, guard),
            ::core::option::Option::Some(inst) => self.complete_inline(code, b, insts, q, inst, guard, k_fresh),
        }
    }

    /// What a commit's site does in a session's step: the walk's position
    /// is kept as the event's cursor, and the step stops there once its
    /// budget of commits is spent, else it goes on in the same region.
    fn at_commit() -> TokenStream2 {
        quote! {
            if pausing {
                committed.push(*pos as u32);
                *budget = (*budget).saturating_sub(1);
                if *budget == 0 {
                    return Outcome::Output;
                }
            }
        }
    }

    /// The production's method or constructor over `taken`, its span from
    /// where it began and its depth a level more for a rule: a block that
    /// is `Some` of the value, with its depth where nesting is counted, and
    /// `None` where a batch has a finding already, the method refused, or
    /// the limit was passed.
    fn make(&self, r: u32, began: TokenStream2, deep0: TokenStream2, taken: Vec<TokenStream2>) -> syn::Result<TokenStream2> {
        let a = self.model.lhs(r);
        let value = self.model.value(r, &taken)?;
        let runtime = self.runtime;
        let refused = quote! {
            if Self::found(first, Error::Semantic(e), pausing) { return Outcome::Finding; }
            ::core::option::Option::None
        };
        let bump = u32::from(self.model.is_enum(a) && self.model.class[a as usize] != Class::Action);
        let made = match self.nesting {
            ::core::option::Option::None => quote! {
                match #value {
                    ::core::result::Result::Ok(v) => ::core::option::Option::Some(v),
                    ::core::result::Result::Err(e) => { #refused }
                }
            },
            ::core::option::Option::Some(limit) => {
                let us = limit as usize;
                quote! {
                    match #value {
                        ::core::result::Result::Ok(v) => {
                            let deep = #deep0 + #bump;
                            if deep > #limit {
                                let offset = spans.get(end.saturating_sub(1) as usize).map_or(input.len(), |&(from, _)| from as usize);
                                if Self::found(first, Error::Syntax(#runtime::error::Error::limit(offset, "nesting", #us)), pausing) { return Outcome::Finding; }
                                ::core::option::Option::None
                            } else {
                                ::core::option::Option::Some((v, deep))
                            }
                        }
                        ::core::result::Result::Err(e) => { #refused }
                    }
                }
            }
        };
        Ok(quote! {{
            if !pausing && first.is_some() {
                ::core::option::Option::None
            } else {
                let end = *pos as u32;
                let began = if #began == u32::MAX { end } else { #began };
                let span: Span = Self::span_of(spans.of(), began, end);
                #made
            }
        }})
    }

    /// The depth out of a made value, where nesting is counted, and the
    /// value without it.
    fn undepth(&self, v: &Ident) -> TokenStream2 {
        self.nesting.map(|_| quote! { let deep_v = #v.as_ref().map(|(_, deep)| *deep).unwrap_or(0u32); let #v = #v.map(|(v, _)| v); }).unwrap_or_default()
    }

    /// An inlined production's value into its parent's carrier at `e`:
    /// `began` is where the child began; `insts` the parent's, empty for
    /// the entry production. The parent goes on from `e + 1`.
    fn deliver(&mut self, code: &mut TokenStream2, b: &mut Bindings, insts: &mut Vec<Inst>, e: usize, v: &Ident, began: TokenStream2, deep: TokenStream2, k_fresh: bool, stop: bool) -> syn::Result<()> {
        let (began_p, depth_p, carriers) = match insts.last() {
            ::core::option::Option::Some(inst) => {
                let (began, depth, carriers) = self.places(inst, inst.prod);
                (quote! { *#began }, depth.map(|d| quote! { *#d }), carriers.iter().map(|c| quote! { *#c }).collect())
            }
            ::core::option::Option::None => {
                let (began, depth, carriers) = self.context(b, insts, self.entry.0);
                (began, Some(depth), carriers)
            }
        };
        let parent_q = insts.last().map(|i| i.prod).unwrap_or(self.entry.0);
        // The parent's carrier at `e`: a nonterminal's position, among its carriers.
        let field = &carriers[self.carriers_of[parent_q as usize].iter().position(|(d, _, _)| *d == e).expect("a nonterminal carries its type")];
        code.extend(quote! {
            #field = #v;
            if #began_p == u32::MAX { #began_p = #began; }
        });
        if let (Some(depth_p), true) = (depth_p, self.nesting.is_some()) {
            code.extend(quote! { #depth_p = #depth_p.max(#deep); });
        }
        // The entry production is a continuation: the walk comes back to it
        // at `e + 1`, by its dot, wherever this arm leaves the region.
        let on = (insts.is_empty() && (stop || self.is_entry(parent_q, e + 1))).then(|| {
            let next = proc_macro2::Literal::u8_unsuffixed(e as u8 + 1);
            quote! { *dot = #next; }
        });
        code.extend(on);
        if stop {
            let last = e + 1 == self.syms_of[parent_q as usize].len();
            let stop = Self::at_commit();
            code.extend(quote! {
                *pending = #last;
                #stop
            });
        }
        if insts.is_empty() && self.is_entry(parent_q, e + 1) {
            code.extend(quote! { return Outcome::Yield; });
            return Ok(());
        }
        self.step(code, b, insts, parent_q, e + 1, k_fresh)
    }

    /// The entry production complete, its carriers in its continuation on
    /// the stack: the continuation is dropped and the value into whoever
    /// named the nonterminal, a stop after it where its method is a commit.
    fn complete_entry(&mut self, code: &mut TokenStream2, b: &mut Bindings, q: u32, guard: TokenStream2) -> syn::Result<()> {
        // The entry production's places, bound at the arm's top.
        self.entry_places(b, q);
        let cid = format_ident!("C{}", q);
        let names: Vec<Ident> = self.carriers_of[q as usize].iter().map(|(d, _, _)| format_ident!("v{d}")).collect();
        let taken: Vec<TokenStream2> = names.iter().map(|v| quote! { #v.expect("every symbol of a production has its value where it closes") }).collect();
        let made = self.make(q, quote! { began }, quote! { deep0 }, taken)?;
        let v = format_ident!("v");
        let undepth = self.undepth(&v);
        let depth_v = self.nesting.map(|_| quote! { deep_v }).unwrap_or_else(|| quote! { 0u32 });
        // Who named the nonterminal: each production naming it, a
        // continuation, told apart by its dot where it names it twice.
        let a = self.model.lhs(q);
        let depth_pat = self.nesting.map(|_| quote! { depth, });
        let depth_line = self.nesting.map(|_| quote! { *depth = (*depth).max(#depth_v); });
        let arms: Vec<TokenStream2> = self
            .productions
            .iter()
            .flat_map(|&p| self.syms_of[p as usize].iter().enumerate().filter(|(_, s)| matches!(s, PlanSym::Nt(c) if *c == a)).map(move |(d, _)| (p, d)))
            // A continuation is where a completed nonterminal is named.
            .filter(|(p, _)| self.crossing[*p as usize])
            .map(|(p, d)| {
                let pid = format_ident!("C{}", p);
                let field = self.model.carriers_of(p).iter().find(|(at, _, _)| *at == d).expect("a nonterminal carries its type").2.clone();
                let next = proc_macro2::Literal::u8_unsuffixed(d as u8 + 1);
                let again = self.syms_of[p as usize].iter().filter(|s| matches!(s, PlanSym::Nt(c) if *c == a)).count() > 1;
                let at = proc_macro2::Literal::u8_unsuffixed(d as u8);
                let guard_dot = again.then(|| quote! { if *dot == #at });
                let last = self.syms_of[p as usize].len() == 1 && d + 1 == 1;
                quote! {
                    ::core::option::Option::Some(Cont::#pid { dot, start, #depth_pat #field, .. }) #guard_dot => {
                        *dot = #next;
                        *#field = #v;
                        if *start == u32::MAX { *start = began; }
                        #depth_line
                        *pending = #last;
                    }
                }
            })
            .collect();
        let stop = self.model.is_commit(q).then(Self::at_commit);
        // The start rule's value is the root; any other's goes into a
        // continuation under it.
        let at_bottom = if a == self.model.start {
            quote! {
                ::core::option::Option::None => {
                    if let ::core::option::Option::Some(#v) = #v { *root = ::core::option::Option::Some(#v); }
                    *pending = false;
                }
            }
        } else {
            quote! { ::core::option::Option::None => ::core::unreachable!("only the start rule closes with no continuation under it"), }
        };
        let takes = self.entry_takes(q);
        code.extend(quote! {
            #guard
            #takes
            let ::core::option::Option::Some(frame) = conts.pop() else { ::core::unreachable!("the entry production's continuation is on the stack") };
            let Cont::#cid { .. } = frame else { ::core::unreachable!("the production's own continuation is on the stack") };
            let #v = #made;
            #undepth
            match conts.last_mut() {
                #(#arms)*
                #at_bottom
                _ => ::core::unreachable!("a value goes into a continuation that names it where it stands"),
            }
            #stop
            return Outcome::Yield;
        });
        Ok(())
    }

    /// A recursive production of a loop at its last symbol, the looped
    /// nonterminal: its carriers go to the loop's accumulation, and the
    /// choice is made again by the same arm. The production's places are
    /// the innermost instance's.
    fn pile_up(&mut self, code: &mut TokenStream2, q: u32, site: usize) -> syn::Result<()> {
        let (began, depth, _) = self.places(&self.inner, q);
        let last = self.syms_of[q as usize].len() - 1;
        let tag = (self.sites[site].recursive.len() > 1).then(|| {
            let at = self.sites[site].recursive.iter().position(|&r| r == q).expect("a recursive production of the loop");
            proc_macro2::Literal::u8_unsuffixed(at as u8)
        });
        let tag = tag.map(|t| quote! { #t, }).unwrap_or_default();
        let depth = depth.as_ref().map(|d| quote! { *#d, }).unwrap_or_default();
        let carriers: Vec<TokenStream2> = self.carriers_of[q as usize].iter().filter(|(d, _, _)| *d != last).map(|(d, _, _)| {
            let v = format_ident!("{}v{d}", self.inner.prefix);
            quote! { #v.take().expect("every symbol of a production has its value where it closes") }
        }).collect();
        let acc = self.sites[site].acc.clone();
        let choose = proc_macro2::Literal::u8_unsuffixed(self.sites[site].choose);
        code.extend(quote! {
            if !(!pausing && first.is_some()) {
                #acc.push((*#began, #depth #tag #(#carriers),*));
            }
            *rdot = #choose;
            continue;
        });
        Ok(())
    }

    /// An inlined production complete: its value to where its return says,
    /// and the walk on from there.
    fn complete_inline(&mut self, code: &mut TokenStream2, b: &mut Bindings, insts: &mut Vec<Inst>, q: u32, inst: Inst, guard: TokenStream2, k_fresh: bool) -> syn::Result<()> {
        let (began, depth, names) = self.places(&inst, q);
        let deep0 = depth.as_ref().map(|d| quote! { *#d }).unwrap_or_else(|| quote! { 0u32 });
        let taken: Vec<TokenStream2> = names.iter().map(|v| quote! { #v.take().expect("every symbol of a production has its value where it closes") }).collect();
        match inst.ret {
            Ret::Loop { .. } => ::core::unreachable!("a loop's recursive production piles up at its last symbol, before it is complete"),
            Ret::Base { site } => {
                let made = self.make(q, quote! { *#began }, deep0.clone(), taken)?;
                let acc = self.sites[site].acc.clone();
                let recursive = self.sites[site].recursive.clone();
                let parent_e = self.sites[site].parent_e;
                let v = format_ident!("v");
                // The fold: the base's value, then each recursive production's
                // method from the last item back, as the reductions come.
                let mut fold = Vec::new();
                for &r in &recursive {
                    let n_r = self.syms_of[r as usize].len();
                    let args: Vec<TokenStream2> = self.carriers_of[r as usize].iter().filter(|(d, _, _)| *d != n_r - 1).enumerate().map(|(i, (d, _, _))| {
                        let c = format_ident!("c{i}");
                        self.model.finished(r, *d, quote! { #c })
                    }).collect();
                    let (name, _, at_span) = self.model.method(r);
                    let m = ident(&name, at_span)?;
                    let a = self.model.lhs(r);
                    let bump = u32::from(self.model.is_enum(a) && self.model.class[a as usize] != Class::Action);
                    let runtime = self.runtime;
                    let depth = self.nesting.map(|limit| {
                        let us = limit as usize;
                        quote! {
                            let deep = deep_i.max(deep_r) + #bump;
                            if deep > #limit {
                                let offset = spans.get(end.saturating_sub(1) as usize).map_or(input.len(), |&(from, _)| from as usize);
                                if Self::found(first, Error::Syntax(#runtime::error::Error::limit(offset, "nesting", #us)), pausing) { return Outcome::Finding; }
                                break;
                            }
                        }
                    });
                    let set = self.nesting.map(|_| quote! { ::core::option::Option::Some((x, deep)) }).unwrap_or_else(|| quote! { ::core::option::Option::Some(x) });
                    fold.push(quote! {
                        {
                            let end = *pos as u32;
                            let span: Span = Self::span_of(spans.of(), start_i, end);
                            #depth
                            match <S as Semantics<'i>>::#m(&mut *state, span, #(#args),*, r) {
                                ::core::result::Result::Ok(x) => { #set }
                                ::core::result::Result::Err(e) => {
                                    if Self::found(first, Error::Semantic(e), pausing) { return Outcome::Finding; }
                                    ::core::option::Option::None
                                }
                            }
                        }
                    });
                }
                let tag_pat = (recursive.len() > 1).then(|| quote! { tag, });
                let depth_pat = self.nesting.map(|_| quote! { deep_i, });
                let depth_bind = self.nesting.map(|_| quote! { let Some((r, deep_r)) = v else { break }; }).unwrap_or_else(|| quote! { let Some(r) = v else { break }; });
                let carriers_pat: Vec<TokenStream2> = (0..self.carriers_of[recursive[0] as usize].len().saturating_sub(1)).map(|i| format_ident!("c{i}")).map(|c| quote! { #c, }).collect();
                // One recursive production: its method, told by the carriers'
                // shape; more: by the tag the accumulation kept.
                let dispatch = if recursive.len() > 1 {
                    let tagged: Vec<TokenStream2> = fold.into_iter().enumerate().map(|(at, body)| {
                        let tag = proc_macro2::Literal::u8_unsuffixed(at as u8);
                        quote! { #tag => #body }
                    }).collect();
                    quote! { match tag { #(#tagged)* _ => ::core::unreachable!("a loop's recursive production") } }
                } else {
                    fold.into_iter().next().expect("a loop recurses")
                };
                code.extend(quote! {
                    #guard
                    let mut #v = #made;
                    let taken = ::std::mem::take(#acc);
                    let began_b = taken.first().map_or(*#began, |t| t.0);
                    for (start_i, #depth_pat #tag_pat #(#carriers_pat),*) in taken.into_iter().rev() {
                        #depth_bind
                        #v = #dispatch;
                    }
                });
                let began_b = quote! { began_b };
                let deep_b = self.nesting.map(|_| quote! { #v.as_ref().map(|(_, deep)| *deep).unwrap_or(0u32) }).unwrap_or_else(|| quote! { 0u32 });
                self.deliver(code, b, insts, parent_e, &v, began_b, deep_b, k_fresh, false)
            }
            Ret::Parent { e } => {
                let made = self.make(q, quote! { *#began }, deep0.clone(), taken)?;
                let v = format_ident!("v");
                code.extend(quote! { #guard let #v = #made; });
                let deep_v = self.nesting.map(|_| quote! { #v.as_ref().map(|(_, deep)| *deep).unwrap_or(0u32) }).unwrap_or_else(|| quote! { 0u32 });
                self.deliver(code, b, insts, e, &v, quote! { *#began }, deep_v, k_fresh, false)
            }
            Ret::Commit { e } => {
                let made = self.make(q, quote! { *#began }, deep0.clone(), taken)?;
                let v = format_ident!("v");
                code.extend(quote! { #guard let #v = #made; });
                let deep_v = self.nesting.map(|_| quote! { #v.as_ref().map(|(_, deep)| *deep).unwrap_or(0u32) }).unwrap_or_else(|| quote! { 0u32 });
                self.deliver(code, b, insts, e, &v, quote! { *#began }, deep_v, k_fresh, true)
            }
            Ret::Root => {
                let made = self.make(q, quote! { *#began }, deep0.clone(), taken)?;
                let v = format_ident!("v");
                let undepth = self.undepth(&v);
                let stop = self.model.is_commit(q).then(Self::at_commit);
                code.extend(quote! {
                    #guard
                    let #v = #made;
                    #undepth
                    if let ::core::option::Option::Some(#v) = #v { *root = ::core::option::Option::Some(#v); }
                    *pending = false;
                    #stop
                    return Outcome::Yield;
                });
                Ok(())
            }
        }
    }

    /// The walk through the regions, the `Parser` over it and the batch:
    /// one region function an entry, its arms the positions a token is
    /// looked at by. `tokens` and `ignored` are the scanning session's.
    fn emit(mut self, tokens: &syn::Path, ignored: &[Ident]) -> syn::Result<FramesOut> {
        let start = self.model.start;
        let mut conts: Vec<u32> = self.productions.iter().copied().filter(|&r| self.crossing[r as usize]).collect();
        conts.sort_unstable();
        conts.dedup();
        let cont_variants = conts.iter().map(|&r| {
            let cid = format_ident!("C{}", r);
            let depth = self.nesting.map(|_| quote! { depth: u32, });
            let fields = self.carriers_of[r as usize].iter().map(|(_, t, v)| quote! { #v: ::core::option::Option<#t>, });
            quote! { #cid { dot: u8, start: u32, #depth #(#fields)* }, }
        });
        let kinds = quote! {
            /// A production still open where the walk stopped, kept on the
            /// stack: how far it is (`dot`, a region's entry when the walk
            /// comes back to it), where its first token stood, how deep its
            /// values are, and what its symbols have collected. Nothing else:
            /// a child's value is placed here once.
            #[allow(dead_code, non_camel_case_types)]
            enum Cont<'i, S: Semantics<'i>> {
                #(#cont_variants)*
            }
        };
        // Every entry's region: its arms and the locals they name.
        let mut regions: Vec<Vec<(u8, TokenStream2)>> = Vec::new();
        let mut states: Vec<(Vec<TokenStream2>, Vec<TokenStream2>, Vec<TokenStream2>)> = Vec::new();
        let entries = self.entries.clone();
        for (k, &(p, d)) in entries.iter().enumerate() {
            self.names.clear();
            self.locals.clear();
            self.inits.clear();
            self.work.clear();
            self.next_id = 0;
            self.prefix = 0;
            self.sites.clear();
            self.entry = (p, d);
            let mut insts: Vec<Inst> = Vec::new();
            let mut arms = Vec::new();
            if k == 0 {
                // The start's choice: its production by the kind, the walk
                // inlined where it crosses no commit, a continuation else.
                let mut code = TokenStream2::new();
                let ctx = BTreeSet::from([self.model.plan.eof_col()]);
                let mut b = Bindings::new();
                self.open(&mut code, start, ctx, &mut b, &mut insts, &|_| Ret::Root)?;
                let Bindings { prelude, .. } = b;
                arms.push((0u8, quote! { #prelude #code }));
                regions.push(arms);
                states.push((self.names.clone(), self.locals.clone(), self.inits.clone()));
                continue;
            }
            self.work.push(Work::Pos { id: 0, insts, q: p, e: d });
            while !self.work.is_empty() {
                let work = self.work.remove(0);
                let mut code = TokenStream2::new();
                let mut b = Bindings::new();
                let id = match work {
                    Work::Pos { id, insts: mut at, q, e } => {
                        self.step(&mut code, &mut b, &mut at, q, e, true)?;
                        id
                    }
                    Work::Choose { id, insts: mut at, site } => {
                        self.choose(&mut code, &mut b, &mut at, site)?;
                        id
                    }
                };
                let Bindings { prelude, .. } = b;
                arms.push((id, quote! { #prelude #code }));
            }
            arms.sort_by_key(|(id, _)| *id);
            states.push((self.names.clone(), self.locals.clone(), self.inits.clone()));
            regions.push(arms);
        }
        let state_variants = self.entries.iter().enumerate().map(|(k, _)| {
            let eid = format_ident!("E{k}");
            let (_, locals, _) = &states[k];
            quote! { #eid { #(#locals)* }, }
        });
        let slots = quote! {
            /// What the region the walk is in has collected so far: one
            /// variant a region, its inlined productions' starts and carriers
            /// and its loops' accumulations, all in one value the walk keeps.
            #[allow(dead_code, non_camel_case_types)]
            enum RState<'i, S: Semantics<'i>> {
                #(#state_variants)*
                /// The walk's own lifetime and state, where no region's
                /// locals name them.
                __Owns(::core::marker::PhantomData<(fn(&'i ()), fn(S))>),
            }
        };
        let region_fns: Vec<TokenStream2> = regions.iter().enumerate().map(|(k, arms)| {
            let eid = format_ident!("E{k}");
            let name = format_ident!("region_{}", k);
            let (names, _, _) = &states[k];
            let arms: Vec<TokenStream2> = arms.iter().map(|(id, code)| {
                let id = proc_macro2::Literal::u8_unsuffixed(*id);
                quote! { #id => { #code } }
            }).collect();
            quote! {
                #[inline(always)]
                fn #name(&mut self, src: Src<'_>, state: &mut S, pausing: bool) -> Outcome {
                    let Self { input, spans, conts, rstate, rdot, pos, kinds, eof, root, first, pending, told, budget, committed, .. } = self;
                    let RState::#eid { #(#names)* } = rstate else { ::core::unreachable!("the walk's region") };
                    loop {
                        let ::core::option::Option::Some(k) = Self::peek(src, *pos, kinds, *eof) else { return Outcome::NeedInput };
                        match *rdot {
                            #(#arms)*
                            _ => ::core::unreachable!("a dot is within the region"),
                        }
                    }
                }
            }
        }).collect();
        let entry_dispatch: Vec<TokenStream2> = conts.iter().map(|&r| {
            let cid = format_ident!("C{}", r);
            let dots: Vec<TokenStream2> = self.entries.iter().enumerate().filter(|(_, (q, _))| *q == r).map(|(k, (_, d))| {
                let id = proc_macro2::Literal::u8_unsuffixed(k as u8);
                let dot = proc_macro2::Literal::u8_unsuffixed(*d as u8);
                quote! { #dot => #id, }
            }).collect();
            quote! { Cont::#cid { dot, .. } => match *dot { #(#dots)* _ => ::core::unreachable!("a continuation stands at a region's entry") }, }
        }).collect();
        let enters: Vec<TokenStream2> = self.entries.iter().enumerate().map(|(k, _)| {
            let eid = format_ident!("E{k}");
            let (_, _, inits) = &states[k];
            let id = proc_macro2::Literal::u8_unsuffixed(k as u8);
            quote! { #id => { self.rstate = RState::#eid { #(#inits)* }; self.rdot = 0u8; } }
        }).collect();
        let calls: Vec<TokenStream2> = self.entries.iter().enumerate().map(|(k, _)| {
            let id = proc_macro2::Literal::u8_unsuffixed(k as u8);
            let name = format_ident!("region_{}", k);
            quote! { #id => Self::#name(self, src, state, pausing), }
        }).collect();
        let start_ty = self.model.types[start as usize].as_ref().expect("the start is a rule");
        let grammar = self.model.origin[start as usize].0;
        let root_doc = format!("the start rule `{grammar}`'s value, `S::{start_ty}`.");
        let runtime = self.runtime;
        let init0 = &states[0].2;
        let keep_chunk = (!ignored.is_empty()).then(|| quote! { __parso_keep_seen(&mut self.chunk); });
        let walk = quote! {
            /// How a step of the walk ended.
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Outcome {
                /// The token at the position is needed to go on.
                NeedInput,
                /// A commit's method ran and its value is where its
                /// production takes it: the step stopped there.
                Output,
                /// The input is accepted, at the end of it.
                Finished,
                /// The token at the position is refused.
                Refused,
                /// A method refused, or the nesting limit was passed: the
                /// finding is kept in `first`.
                Finding,
                /// The region is done with: another is entered, by the
                /// continuation on the stack.
                Yield,
            }

            /// Where the walk's tokens come from: given one at a time, the
            /// walk's own buffer and the end of input; or a slice of them
            /// from where the walk stands, the spans with them where the
            /// walk keeps its own.
            #[derive(Clone, Copy)]
            enum Src<'a> {
                Given,
                Kinds { kinds: &'a [u8], base: usize, eof: bool, chunk_spans: &'a [(u32, u32)] },
            }

            /// The descent through the regions: the continuations on the
            /// stack, the region's locals, the dot into it, and the first
            /// finding.
            #[allow(dead_code)]
            struct Walk<'i, 's, S: Semantics<'i>> {
                input: &'i Text,
                spans: Spans<'s>,
                conts: ::std::vec::Vec<Cont<'i, S>>,
                rstate: RState<'i, S>,
                rdot: u8,
                /// The region the walk is in.
                cur: u8,
                /// The last step asked for a token: the walk goes on in its
                /// region where it stood, not from a region's entry.
                resume: bool,
                pos: usize,
                /// The kinds taken, a byte a token: an error said cold, and
                /// with the tokens given one at a time, the ones in hand.
                kinds: ::std::vec::Vec<u8>,
                /// The end of input was given, with the tokens one at a time.
                eof: bool,
                root: ::core::option::Option<S::#start_ty>,
                first: ::core::option::Option<Error<S::Error>>,
                /// The last stop left a production to close before any token
                /// is looked at: a token given now would be one for a position
                /// the walk has not asked for.
                pending: bool,
                /// Told of each token as it is taken, the kind and where it
                /// began: a reader that keeps offsets of its own.
                told: ::core::option::Option<fn(&mut S, u8, u32)>,
                /// The commits a session's step still makes before it stops
                /// at one: a token at a time, one; a slice of them, the
                /// caller's budget. The batch stops at none.
                budget: u32,
                /// Where the walk stood at each commit of the step, a
                /// position a token: the cursor of the event each made, for
                /// a reader that takes the events a batch at a time.
                committed: ::std::vec::Vec<u32>,
            }

            #[allow(unused_variables, unused_mut, unused_assignments, dead_code, clippy::all)]
            impl<'i, 's, S: Semantics<'i>> Walk<'i, 's, S> {
                fn new(input: &'i Text, spans: &'s [(u32, u32)], told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Given(spans),
                        conts: ::std::vec::Vec::new(),
                        rstate: RState::E0 { #(#init0)* },
                        rdot: 0,
                        cur: 0,
                        resume: false,
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        budget: 1,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>, told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(spans),
                        conts: ::std::vec::Vec::new(),
                        rstate: RState::E0 { #(#init0)* },
                        rdot: 0,
                        cur: 0,
                        resume: false,
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        budget: 1,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn scan(input: &'i Text, told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(::std::vec::Vec::new()),
                        conts: ::std::vec::Vec::new(),
                        rstate: RState::E0 { #(#init0)* },
                        rdot: 0,
                        cur: 0,
                        resume: false,
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        budget: 1,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                /// Back to the start of an input: the continuations and the
                /// findings dropped, their room kept.
                fn clear(&mut self) {
                    self.conts.clear();
                    self.rstate = RState::E0 { #(#init0)* };
                    self.rdot = 0;
                    self.cur = 0;
                    self.resume = false;
                    self.pos = 0;
                    self.kinds.clear();
                    self.eof = false;
                    self.root = ::core::option::Option::None;
                    self.first = ::core::option::Option::None;
                    self.pending = false;
                    self.budget = 1;
                    self.committed.clear();
                }

                fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                    self.input = input;
                    self.spans = Spans::Given(spans);
                    self.clear();
                }

                fn reset_scan(&mut self, input: &'i Text) {
                    self.input = input;
                    match &mut self.spans {
                        Spans::Grown(spans) => spans.clear(),
                        Spans::Given(_) => self.spans = Spans::Grown(::std::vec::Vec::new()),
                    }
                    self.clear();
                }

                /// A production's span: from its first token's start to its
                /// last token's end; empty where it ends, if it had no token.
                #[inline(always)]
                fn span_of(spans: &[(u32, u32)], began: u32, end: u32) -> Span {
                    let after = if end == 0 { 0 } else { spans.get(end as usize - 1).map_or(0, |s| s.1) };
                    if began < end { Span::new(spans.get(began as usize).map_or(0, |s| s.0), after) } else { Span::new(after, after) }
                }

                /// A finding is kept: the walk's to stop at in a session
                /// (`true`), the first of a batch's where there was none
                /// before (`false`, and the walk goes on).
                #[inline(always)]
                fn found(first: &mut ::core::option::Option<Error<S::Error>>, e: Error<S::Error>, pausing: bool) -> bool {
                    if pausing {
                        *first = ::core::option::Option::Some(e);
                        return true;
                    }
                    if first.is_none() {
                        *first = ::core::option::Option::Some(e);
                    }
                    false
                }

                /// The token at the position, the end of input where it
                /// stands and the source says so, nothing where the next
                /// token is needed.
                #[inline(always)]
                fn peek(src: Src<'_>, pos: usize, kinds: &[u8], eof: bool) -> ::core::option::Option<u8> {
                    match src {
                        Src::Given => kinds.get(pos).copied().or(eof.then_some(#runtime::source::TK_END)),
                        Src::Kinds { kinds, base, eof, .. } => kinds.get(pos - base).copied().or(eof.then_some(#runtime::source::TK_END)),
                    }
                }

                /// The input given, then as far as the walk goes: a token at
                /// a time for a session, which stops after a commit.
                #[inline]
                fn step(&mut self, given: Input, state: &mut S) -> Outcome {
                    self.budget = 1;
                    match given {
                        Input::Token(k) => {
                            ::core::assert!(self.pos == self.kinds.len() && !self.eof && !self.pending, "a token is given only once the parser has asked for input");
                            self.kinds.push(k);
                        }
                        Input::Eof => {
                            ::core::assert!(self.pos == self.kinds.len() && !self.eof && !self.pending, "the end of input is given only once the parser has asked for input");
                            self.eof = true;
                        }
                        Input::Pending => {}
                    }
                    self.run(Src::Given, state, true)
                }

                /// The batch: every token in `kinds`, the end of input after
                /// them; a method's finding is kept and the walk goes on, for
                /// a syntax error to take priority. The position refused,
                /// where one is.
                fn batch(&mut self, kinds: &[u8], state: &mut S) -> ::core::result::Result<(), usize> {
                    match self.run(Src::Kinds { kinds, base: self.pos, eof: true, chunk_spans: &[] }, state, false) {
                        Outcome::Finished => ::core::result::Result::Ok(()),
                        Outcome::Refused => ::core::result::Result::Err(self.pos),
                        _ => ::core::unreachable!("the batch gives the walk every token"),
                    }
                }

                /// From where the walk stands to its next word: a token
                /// needed, a commit made, the input accepted or refused, or
                /// a method refused. A region runs until one of them, and
                /// yields to the next by the continuation on the stack.
                #[inline(always)]
                fn run(&mut self, src: Src<'_>, state: &mut S, pausing: bool) -> Outcome {
                    loop {
                        if !self.resume {
                            self.cur = match self.conts.last() {
                                ::core::option::Option::None => 0u8,
                                ::core::option::Option::Some(c) => match c {
                                    #(#entry_dispatch)*
                                },
                            };
                            if self.cur == 0 && self.root.is_some() {
                                return match Self::peek(src, self.pos, &self.kinds, self.eof) {
                                    ::core::option::Option::None => Outcome::NeedInput,
                                    ::core::option::Option::Some(#runtime::source::TK_END) => Outcome::Finished,
                                    ::core::option::Option::Some(_) => Outcome::Refused,
                                };
                            }
                            match self.cur {
                                #(#enters)*
                                _ => ::core::unreachable!("a region"),
                            }
                        }
                        self.resume = false;
                        let said = match self.cur {
                            #(#calls)*
                            _ => ::core::unreachable!("a region"),
                        };
                        match said {
                            Outcome::Yield => continue,
                            Outcome::NeedInput => {
                                self.resume = true;
                                return Outcome::NeedInput;
                            }
                            said => return said,
                        }
                    }
                }

                #(#region_fns)*
            }
        };
        let parser = quote! {
            /// A parse with the semantics in progress, its caller's to
            /// keep from one token to the next: the descent through the
            /// productions' regions, the continuations of the productions
            /// open across a stop, and the first finding made. It holds the
            /// input and its tokens' spans; the state is given to each step,
            /// so it is the caller's to read at every stop.
            ///
            /// A step stops after its budget of commits, the methods `output`
            /// named: once the method has run and its value is where its
            /// production takes it. A token at a time the budget is one; a
            /// slice of them carries the caller's, and the walk goes on in
            /// the same region till it is spent, saying where it stood at
            /// each. The other actions are the parse's own: run where they
            /// reduce, with no stop. [`Input::Pending`] goes on from a stop
            /// without running anything again.
            ///
            /// A method's error stops the parse there, as [`parse`] would
            /// have returned it, and nothing after it runs. The batch
            /// [`parse_tokens`] walks on past a finding to let a syntax
            /// error take priority; a session says the finding at once.
            ///
            /// A session made by [`new`] is given its tokens by
            /// [`advance`](Parser::advance), one call each; one made by
            /// [`scan`](Parser::scan) scans the resident input itself, a
            /// chunk at a time by the lexer's `TokenSource`, and is driven
            /// by [`advance_scan`](Parser::advance_scan) alone, which runs
            /// each region through without stopping for a token. That is
            /// incremental scanning of a whole, resident input, not a
            /// bounded stream: the walk's tokens and the spans are kept as
            /// [`new`](Parser::new)'s are. [`reset_scan`](Parser::reset_scan)
            /// turns either into a scanning one; [`reset`](Parser::reset)
            /// into one given its tokens.
            ///
            /// The parser is reused by [`reset`](Parser::reset) and
            /// [`reset_scan`](Parser::reset_scan), which keep the
            /// continuations' room. It keeps nothing in any storage but
            /// itself: it is a value, where the caller keeps it. The batch
            /// entry points keep their own walk, which stops at nothing;
            /// the values, the reductions and the errors are the same ones.
            pub struct Parser<'i, 's, S: Semantics<'i>> {
                walk: Walk<'i, 's, S>,
                status: Status,
                scan: ::core::option::Option<Scan<'i>>,
            }

            impl<'i, 's, S: Semantics<'i>> Parser<'i, 's, S> {
                /// A session at the start of `input`, whose tokens this
                /// lexer found at `spans`: its tokens are
                /// [`advance`](Parser::advance)'s to give, one call each.
                pub fn new(input: &'i Text, spans: &'s [(u32, u32)]) -> Parser<'i, 's, S> {
                    Parser { walk: Walk::new(input, spans, ::core::option::Option::None), status: Status::Going, scan: ::core::option::Option::None }
                }

                /// A session at the start of `input`, whose tokens this
                /// lexer found at `spans`, the session's own as a
                /// [`new`](Parser::new) session's are its caller's: a
                /// reader that keeps the session in itself with the
                /// tokens' kinds, and holds nothing it could lend it,
                /// makes one this way. The spans are read as [`new`]'s
                /// are, and [`span_at`](Parser::span_at) reads them.
                pub fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>) -> Parser<'i, 'static, S> {
                    Parser { walk: Walk::owned(input, spans, ::core::option::Option::None), status: Status::Going, scan: ::core::option::Option::None }
                }

                /// [`owned`](Parser::owned), told of each token as it is
                /// taken: the kind and where it began, before any method
                /// over the tokens after it runs. A reader that keeps
                /// offsets of its own to say an error by makes one this way.
                #[doc(hidden)]
                pub fn owned_told(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>, told: fn(&mut S, u8, u32)) -> Parser<'i, 'static, S> {
                    Parser { walk: Walk::owned(input, spans, ::core::option::Option::Some(told)), status: Status::Going, scan: ::core::option::Option::None }
                }

                /// A session at the start of the resident `input` that
                /// scans its own tokens, a chunk at a time by the
                /// lexer's `TokenSource`, and keeps their spans as it
                /// gives them: driven by [`advance_scan`](Parser::advance_scan),
                /// which needs no [`Input`]. The input is whole and
                /// resident: this is incremental scanning of it, not
                /// a bounded stream, and the walk's tokens and the
                /// spans are kept as [`new`](Parser::new)'s are.
                pub fn scan(input: &'i Text) -> Parser<'i, 's, S> {
                    Parser { walk: Walk::scan(input, ::core::option::Option::None), status: Status::Going, scan: ::core::option::Option::Some(Scan::new(input)) }
                }

                /// Back to the start of another input, to parse it
                /// with the same session given its tokens: the continuations
                /// are dropped, their room kept, a finding or a root not
                /// taken forgotten, and a scanner the session had is dropped.
                pub fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                    self.walk.reset(input, spans);
                    self.status = Status::Going;
                    self.scan = ::core::option::Option::None;
                }

                /// Back to the start of another resident input, to be
                /// scanned by the same session: the scanner, the
                /// chunk's buffers, the continuations and their room are
                /// kept, the values on them dropped, a finding or a
                /// root not taken forgotten. A session given its
                /// tokens becomes one that scans.
                pub fn reset_scan(&mut self, input: &'i Text) {
                    self.walk.reset_scan(input);
                    self.status = Status::Going;
                    match &mut self.scan {
                        ::core::option::Option::Some(scan) => scan.reset(input),
                        ::core::option::Option::None => self.scan = ::core::option::Option::Some(Scan::new(input)),
                    }
                }

                /// Where the parser is: the index, among the tokens it
                /// has been given, of the one it looks at, which moves
                /// on by one with every shift. The token to give next
                /// is `kinds[position()]`, or the end of input past
                /// the last.
                #[inline(always)]
                pub fn position(&self) -> usize {
                    self.walk.pos
                }

                /// The span of the token at `pos`, as the session holds
                /// it: its start and end in the input, [`new`](Parser::new)'s
                /// as the caller gave them and [`owned`](Parser::owned)'s
                /// as the session keeps them. `None` past the last.
                #[inline(always)]
                pub fn span_at(&self, pos: usize) -> ::core::option::Option<(u32, u32)> {
                    self.walk.spans.of().get(pos).copied()
                }

                /// Takes `input` for the token at
                /// [`position`](Parser::position) and goes on until the
                /// parse has one thing to say, each reduction's method
                /// run over `state` as it reduces:
                ///
                /// * [`Progress::NeedInput`]: the token given was
                ///   shifted, or there was none to give and none kept:
                ///   the token at `position` is needed to go on.
                /// * [`Progress::Output`]: a commit's method ran, its
                ///   value where its production takes it.
                ///   [`Input::Pending`] goes on from there.
                /// * [`Progress::Finished`]: the input is accepted;
                ///   the root is [`take_root`](Parser::take_root)'s.
                /// * [`Progress::Error`]: a method refused, or the
                ///   token at `position` is refused; the error is
                ///   [`error`](Parser::error)'s to observe and
                ///   [`take_error`](Parser::take_error)'s to take.
                ///
                /// A token or the end of input is taken only when the
                /// parse has asked for input, nothing being kept: given
                /// otherwise, this panics. Once the parse is finished
                /// or has refused, it takes nothing and says
                /// [`Progress::Finished`] or [`Progress::Error`] again.
                pub fn advance(&mut self, input: Input, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    match self.walk.step(input, state) {
                        Outcome::NeedInput => Progress::NeedInput,
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Yield => ::core::unreachable!("a region yields to the walk, not to the caller"),
                    }
                }

                /// [`advance`](Parser::advance) over a slice of the tokens
                /// from where the walk stands, `eof` saying the end of input
                /// stands after them: the walk runs each region through the
                /// slice without stopping for a token, and says what
                /// `advance` would at its end. The caller gives the next
                /// slice from [`position`](Parser::position) on.
                ///
                /// The step stops after `budget` commits, at least one; till
                /// then each commit's value is delivered and the walk goes on
                /// where `advance` would have stopped, and where the walk
                /// stood at each is [`committed`](Parser::committed)'s to
                /// read, a position an event. An error stops at once.
                #[doc(hidden)]
                pub fn advance_kinds(&mut self, kinds: &[u8], eof: bool, budget: u32, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    ::core::assert!(self.walk.pos == self.walk.kinds.len() && !self.walk.eof, "the slice is given from where the walk stands, nothing kept");
                    self.walk.budget = budget.max(1);
                    let base = self.walk.pos;
                    match self.walk.run(Src::Kinds { kinds, base, eof, chunk_spans: &[] }, state, true) {
                        Outcome::NeedInput => Progress::NeedInput,
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Yield => ::core::unreachable!("a region yields to the walk, not to the caller"),
                    }
                }

                /// One step over the resident input: the scanner's next
                /// chunk, a chunk at a time, run through the regions to the
                /// next commit, the end, or an error, which the scanner's
                /// own is too: a token the lexer refused, or a mode the
                /// input ended inside, said once the tokens before it were
                /// given, so that the actions over them were run and are not
                /// run again. [`Progress::NeedInput`] is never said: the walk
                /// asks for a token only where the scanner has one to give.
                ///
                /// # Panics
                /// If the session was made by [`new`](Parser::new) or
                /// [`reset`](Parser::reset), which give it its tokens
                /// instead: [`scan`](Parser::scan) or
                /// [`reset_scan`](Parser::reset_scan) make one that
                /// scans.
                pub fn advance_scan(&mut self, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    self.walk.budget = 1;
                    // The chunk's tokens run through the regions; where the
                    // walk asks for more than the chunk holds, the next chunk
                    // is fetched, or the end given, and the walk goes on.
                    let said = loop {
                        let Self { scan, walk, status, .. } = self;
                        let scan = scan.as_mut().expect("a session made by `new` is given its tokens; `scan` makes one that scans its own");
                        if scan.taken < scan.chunk.kinds.len() {
                            let base = walk.pos;
                            let said = walk.run(
                                Src::Kinds { kinds: &scan.chunk.kinds[scan.taken..], base, eof: false, chunk_spans: &scan.chunk.spans[scan.taken..] },
                                state,
                                true,
                            );
                            scan.taken += walk.pos - base;
                            if let Outcome::NeedInput = said {
                                continue;
                            }
                            break said;
                        }
                        if let ::core::option::Option::Some(depth) = scan.ended {
                            match __parso_open_refused(depth, scan.last, walk.input.len()) {
                                ::core::option::Option::Some(e) => {
                                    *status = Status::Refused;
                                    walk.first = ::core::option::Option::Some(e);
                                    return Progress::Error;
                                }
                                ::core::option::Option::None => break walk.run(Src::Kinds { kinds: &[], base: walk.pos, eof: true, chunk_spans: &[] }, state, true),
                            }
                        }
                        // The lexer's own error, in a block of its own: the
                        // path to it imports what is beside the grammar.
                        let said = {
                            #[allow(unused_imports)]
                            use super::super::*;
                            match scan.source.next_chunk(&mut scan.chunk) {
                                ::core::result::Result::Ok(#tokens::Chunk::More) => ::core::result::Result::Ok(::core::option::Option::None),
                                ::core::result::Result::Ok(#tokens::Chunk::End(depth)) => ::core::result::Result::Ok(::core::option::Option::Some(depth)),
                                ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                            }
                        };
                        match said {
                            ::core::result::Result::Ok(::core::option::Option::Some(depth)) => scan.ended = ::core::option::Option::Some(depth),
                            ::core::result::Result::Ok(::core::option::Option::None) => {}
                            ::core::result::Result::Err(e) => {
                                *status = Status::Refused;
                                walk.first = ::core::option::Option::Some(Error::Syntax(
                                    #runtime::syntax::Lexing::into_syntax(e, walk.input.len()),
                                ));
                                return Progress::Error;
                            }
                        }
                        if let ::core::option::Option::Some(&kind) = scan.chunk.kinds.last() {
                            scan.last = ::core::option::Option::Some(kind);
                        }
                        #keep_chunk
                        scan.taken = 0;
                    };
                    match said {
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::NeedInput => ::core::unreachable!("the scanner gives the walk every token"),
                        Outcome::Yield => ::core::unreachable!("a region yields to the walk, not to the caller"),
                    }
                }

                /// Where the walk stood at each commit of the last step, in
                /// order: the position, a token's index, at which an event
                /// made there has its cursor, as [`advance`](Parser::advance)
                /// would have stopped. Taken as read.
                #[doc(hidden)]
                pub fn committed(&mut self) -> ::std::vec::Drain<'_, u32> {
                    self.walk.committed.drain(..)
                }

                /// The start rule's value, the input being accepted, taken
                /// once after [`Progress::Finished`]:
                #[doc = #root_doc]
                ///
                /// # Panics
                /// If the input is not accepted, or the root was
                /// taken.
                pub fn take_root(&mut self) -> S::#start_ty {
                    ::core::assert!(::core::matches!(self.status, Status::Finished), "the root is taken after `Progress::Finished`");
                    self.walk.root.take().expect("the root was taken")
                }

                /// The error the parse ended in, while it is kept here:
                /// nothing while the parse goes on, and after the error
                /// was taken.
                pub fn error(&self) -> ::core::option::Option<&Error<S::Error>> {
                    self.walk.first.as_ref()
                }

                /// Takes the error the parse ended in: a method's, or
                /// the grammar's. Said again by `advance` until
                /// [`reset`](Parser::reset), but taken once.
                ///
                /// # Panics
                /// If the parse has not ended in an error, or the
                /// error was taken.
                pub fn take_error(&mut self) -> Error<S::Error> {
                    ::core::assert!(::core::matches!(self.status, Status::Refused), "an error is taken after `Progress::Error`");
                    self.walk.first.take().expect("the error was taken")
                }
            }
        };
        let batch = quote! {
            /// [`parse_tokens`] by the descent through the regions: the same
            /// semantics as the LR tier's batch, each method where the walk
            /// would make its reduction, with no pause at a commit and no
            /// resumable step between the tokens. A syntax error takes
            /// priority over a method's finding made before it; no other
            /// method runs after a finding.
            #[doc(hidden)]
            pub fn __parso_parse_tokens_frames<'i, S>(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
                state: &mut S,
            ) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
            where
                S: Semantics<'i>,
            {
                ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                let mut walk = Walk::new(input, spans, ::core::option::Option::None);
                if let ::core::result::Result::Err(pos) = walk.batch(kinds, state) {
                    return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, super::__parso_error(kinds, pos)));
                }
                match walk.first.take() {
                    ::core::option::Option::Some(e) => ::core::result::Result::Err(e),
                    ::core::option::Option::None => ::core::result::Result::Ok(walk.root.take().expect("the root was made")),
                }
            }
        };
        Ok(FramesOut { kinds: quote! { #kinds #slots }, walk, parser, batch, regions: true })
    }
}

/// `pub mod semantics`, or why this grammar can't have one. Given the LR
/// tables, a grammar one token decides gets a session that descends where
/// the walk makes its reductions, by the schedule `descent::schedule` reads
/// of them: through commit regions where `output` named the stops and the
/// grammar's loops allow them, else through frames; otherwise it keeps the
/// LR walk. A tier's value is its rule's, on the rule's stack: a descent has
/// no place for one, and a grammar with tiers is not predictive anyway.
pub(super) fn semantics_mod(
    plan: &MacroPlan<'_>,
    start: u32,
    runtime: &TokenStream2,
    tokens: &syn::Path,
    spans: &NameSpans<'_>,
    ignored: &[Ident],
    nesting: Option<u32>,
    lr: Option<&MacroLr<'_>>,
    output: &[(String, Span)],
    silents: &[(String, Span)],
) -> Result<TokenStream2, syn::Error> {
    let mut model = Model::of(plan, start, spans, silents)?;
    let (types, methods) = model.trait_items()?;
    let fold = model.fold_actions(nesting, runtime)?;
    model.check_output(output)?;
    let descent = match model.class.iter().all(|&c| c != Class::Tier) {
        false => ::core::option::Option::None,
        true => lr.and_then(|lr| crate::descent::schedule(plan, lr, &|r| model.class[model.lhs(r) as usize] == Class::Action)),
    };
    // Where `output` named the commits, the descent is written in regions;
    // a grammar whose loops a region's locals cannot follow keeps the frames.
    let frames = match descent {
        ::core::option::Option::None => ::core::option::Option::None,
        ::core::option::Option::Some(schedule) => match &model.commits {
            ::core::option::Option::None => ::core::option::Option::Some(model.frames(&schedule, runtime, nesting)?),
            ::core::option::Option::Some(_) => match Regions::new(&model, &schedule, runtime, nesting) {
                ::core::result::Result::Ok(regions) => ::core::option::Option::Some(regions.emit(tokens, ignored)?),
                ::core::result::Result::Err(_) => ::core::option::Option::Some(model.frames(&schedule, runtime, nesting)?),
            },
        },
    };
    Ok(model.entry_points(runtime, tokens, ignored, nesting, &types, &methods, &fold, frames.as_ref()))
}

impl<'a, 'g> Model<'a, 'g> {
    /// The walk: what every nonterminal is and is named, and every
    /// refusal a grammar whose semantics can't be written says here and
    /// not while they are emitted: two types or two methods of one name,
    /// a type named as the trait's own `Error`, and a separator a `Vec`
    /// of items would drop.
    fn of(plan: &'a MacroPlan<'g>, start: u32, spans: &'a NameSpans<'a>, silents: &[(String, Span)]) -> Result<Model<'a, 'g>, syn::Error> {
        let nts = plan.nonterminals();
        let n = nts.len();
        let origin: Vec<(&'a str, Made)> = nts.iter().map(|name| spans.lowered.origin(name)).collect();
        let mut class: Vec<Class> = origin.iter().map(|&(_, made)| class_of(made)).collect();
        for a in 0..n {
            if class[a] == Class::Rule && silents.iter().any(|(name, _)| name == nts[a]) {
                class[a] = Class::Silent;
            }
        }
        let canon: Vec<u32> = (0..n)
            .map(|a| match class[a] {
                Class::Tier => {
                    let rule = origin[a].0;
                    nts.iter().position(|name| *name == rule).expect("a tier's rule is a nonterminal") as u32
                }
                _ => a as u32,
            })
            .collect();
        let mut rules_of = vec![Vec::new(); n];
        for r in 1..plan.rules() as u32 {
            if plan.rule_prod(r).is_some_and(|p| *p == NEXT_TIER) {
                continue;
            }
            rules_of[canon[plan.rule_lhs(r) as usize] as usize].push(r);
        }
        let rule_span = |rule: &str| spans.rules.iter().find(|(r, _)| r == rule).map_or_else(Span::call_site, |(_, s)| *s);

        // A group a field holds is named by the field: `op:( … )` in
        // rule `expr` is `ExprOp`, where no other group would be.
        let mut group_names: Vec<Option<GroupName>> = (0..n).map(|_| None).collect();
        {
            let mut proposed: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
            for r in 1..plan.rules() as u32 {
                let nt = &nts[plan.rule_lhs(r) as usize];
                let Some(label) = plan.rule_prod(r) else { continue };
                let Some((_, _, fields)) = spans.lowered.fields.iter().find(|(n, l, _)| n == nt && l == label) else { continue };
                for (sym, name) in surface_syms(plan, &spans.lowered, r).iter().zip(fields) {
                    if let (PlanSym::Nt(b), Some(name)) = (sym, name)
                        && class[*b as usize] == Class::Group
                    {
                        let rule = origin[*b as usize].0;
                        proposed.entry(format!("{}{}", camel(rule), camel(name))).or_default().push((*b as usize, name.clone()));
                    }
                }
            }
            for (ty, groups) in proposed {
                if let [(only, field)] = &groups[..] {
                    group_names[*only] = Some(GroupName { ty, mid: snake(field) });
                }
            }
        }

        // The types, and that no two share one name, nor the trait's own.
        let mut taken: BTreeMap<String, (String, Span)> = BTreeMap::new();
        let mut model = Model {
            plan,
            start,
            n,
            commits: None,
            origin,
            class,
            canon,
            rules_of,
            types: vec![None; n],
            mids: vec![String::new(); n],
            spans,
        };
        for a in 0..n {
            let rule = model.origin[a].0;
            let (ty, mid, said) = match model.class[a] {
                Class::Rule => (camel(nts[a]), String::new(), format!("rule `{rule}`")),
                Class::Action => {
                    let action = spans.lowered.sugar.iter().find_map(|s| match (&s.nt, &s.item) {
                        (nt, parso_dsl::grammar::Item::Action(action)) if *nt == nts[a] => Some(action),
                        _ => None,
                    }).expect("an action nonterminal has its name");
                    (camel(&action.name), String::new(), format!("action `{}`", action.name))
                }
                Class::Group => {
                    let (ty, mid) = match &group_names[a] {
                        Some(named) => (named.ty.clone(), named.mid.clone()),
                        None => match model.origin[a] {
                            (_, Made::Group(k)) => (format!("{}Group{k}", camel(rule)), format!("group{k}")),
                            _ => unreachable!("a group's class is of `Made::Group`"),
                        },
                    };
                    let said = format!("the group `{mid}` of rule `{rule}`");
                    (ty, mid, said)
                }
                _ => continue,
            };
            let at = match model.class[a] {
                Class::Action => model.action_span(a as u32),
                _ => rule_span(rule),
            };
            if ty == "Error" {
                return Err(syn::Error::new(
                    at,
                    format!("`semantics`: {said} would be the type `Error`, which is the trait's own"),
                ));
            }
            if let Some((other, _)) = taken.insert(ty.clone(), (said.clone(), at)) {
                return Err(syn::Error::new(at, format!("`semantics`: {other} and {said} would both be the type `{ty}`")));
            }
            model.types[a] = Some(ident(&ty, at)?);
            model.mids[a] = mid;
        }

        // The methods, and that no two share one name.
        let mut methods: BTreeMap<String, String> = BTreeMap::new();
        for r in 1..plan.rules() as u32 {
            if model.is_next(r) || !model.is_enum(model.lhs(r)) {
                continue;
            }
            let (name, said, span) = model.method(r);
            if let Some(other) = methods.insert(name.clone(), said.clone()) {
                return Err(syn::Error::new(span, format!("`semantics`: {other} and {said} would both be the method `{name}`")));
            }
        }

        // A separator that carries text would be dropped from a `Vec` of
        // items, and semantics that forget input are not these.
        for a in 0..n as u32 {
            let said = |what: &str| {
                let rule = model.origin[a as usize].0;
                format!("`semantics`: a `{what}` list in rule `{rule}` has a separator that carries text or a rule, which a `Vec` of items would drop; write the list out as rules")
            };
            if model.class[a as usize] == Class::Trail {
                let mut syms = model.syms(model.rule_named(a, "more"));
                syms.pop();
                let between = syms.split_off(model.list_item(a).len());
                if model.any_carrier(&between) {
                    return Err(syn::Error::new(rule_span(model.origin[a as usize].0), said("sep_trailing")));
                }
            }
            if model.class[a as usize] == Class::Tail {
                let mut syms = model.syms(model.rule_named(a, "more"));
                syms.pop();
                let item = model.list_item(a).len();
                syms.truncate(syms.len() - item);
                if model.any_carrier(&syms) {
                    return Err(syn::Error::new(rule_span(model.origin[a as usize].0), said("sep")));
                }
            }
        }
        Ok(model)
    }

    /// A production's symbols, a tier named by its rule.
    fn syms(&self, r: u32) -> Vec<PlanSym> {
        let mut syms = self.plan.rule_syms(r);
        for sym in &mut syms {
            if let PlanSym::Nt(b) = sym {
                *b = self.canon[*b as usize];
            }
        }
        syms
    }

    /// Whose production it is, a tier's being its rule's.
    fn lhs(&self, r: u32) -> u32 {
        self.canon[self.plan.rule_lhs(r) as usize]
    }

    /// The production that takes a tier to the next: it makes nothing,
    /// the value under it being the rule's already.
    fn is_next(&self, r: u32) -> bool {
        self.plan.rule_prod(r).is_some_and(|p| *p == NEXT_TIER)
    }

    /// The production of `a` with this label.
    fn rule_named(&self, a: u32, label: &str) -> u32 {
        *self.rules_of[a as usize]
            .iter()
            .find(|&&r| self.plan.rule_prod(r).is_some_and(|p| *p == label))
            .expect("the lowering made this production")
    }

    fn is_enum(&self, a: u32) -> bool {
        matches!(self.class[a as usize], Class::Rule | Class::Group | Class::Action)
    }

    /// Whether a production's method is one a session stops after: every
    /// positioned action's where `output` named none, the named ones where
    /// it did. A sugar's constructor is never one.
    fn is_commit(&self, r: u32) -> bool {
        if !self.is_enum(self.lhs(r)) {
            return false;
        }
        match &self.commits {
            ::core::option::Option::None => self.class[self.lhs(r) as usize] == Class::Action,
            ::core::option::Option::Some(names) => names.contains(&self.method(r).0),
        }
    }

    /// `output`'s names are methods of this grammar, each once: the
    /// lowering refused the duplicates and the empty list; a name no method
    /// has is refused here, where it is written.
    fn check_output(&mut self, output: &[(String, Span)]) -> Result<(), syn::Error> {
        if output.is_empty() {
            return Ok(());
        }
        let methods: BTreeSet<String> = (1..self.plan.rules() as u32)
            .filter(|&r| !self.is_next(r) && self.is_enum(self.lhs(r)))
            .map(|r| self.method(r).0)
            .collect();
        for (name, span) in output {
            if !methods.contains(name) {
                return Err(syn::Error::new(
                    *span,
                    format!("`output` names `{name}`: no action or production of this grammar has that method"),
                ));
            }
        }
        self.commits = ::core::option::Option::Some(output.iter().map(|(name, _)| name.clone()).collect());
        Ok(())
    }

    /// The item of a list: the symbols of one element, without the
    /// nonterminal that continues it or the separator before it.
    fn list_item(&self, a: u32) -> Vec<PlanSym> {
        match self.class[a as usize] {
            Class::Rep => {
                let mut syms = self.syms(self.rule_named(a, "more"));
                syms.pop();
                syms
            }
            Class::Trail => self.syms(self.rule_named(a, "one")),
            Class::Sep => {
                let mut syms = self.syms(self.rule_named(a, "some"));
                syms.pop();
                syms
            }
            Class::Tail => {
                let list = self.parent(a).expect("a tail belongs to a list");
                let n = self.list_item(list).len();
                let mut syms = self.syms(self.rule_named(a, "more"));
                syms.pop();
                syms.split_off(syms.len() - n)
            }
            _ => unreachable!("not a list"),
        }
    }

    /// The list a tail is the tail of: the one nonterminal, besides
    /// itself, whose production names it.
    fn parent(&self, tail: u32) -> Option<u32> {
        (1..self.plan.rules() as u32)
            .filter_map(|r| {
                let lhs = self.lhs(r);
                (self.class[lhs as usize] != Class::Action && self.syms(r).contains(&PlanSym::Nt(tail)) && lhs != tail).then_some(lhs)
            })
            .next()
    }

    fn is_silent(&self, sym: &PlanSym) -> bool {
        matches!(*sym, PlanSym::Nt(b) if self.class[b as usize] == Class::Silent)
    }

    fn carries(&self, sym: &PlanSym) -> bool {
        match *sym {
            PlanSym::Nt(b) => self.class[b as usize] != Class::Silent,
            PlanSym::Term(col) => matches!(self.plan.term(col), ExpectedTerm::Term(Term::Payload(_))),
        }
    }

    fn any_carrier(&self, syms: &[PlanSym]) -> bool {
        syms.iter().any(|s| self.carries(s))
    }

    /// Where the action that made nonterminal `a` is written.
    fn action_span(&self, a: u32) -> Span {
        let nt = self.plan.nonterminals()[a as usize];
        self.spans.actions.iter().find(|(n, _)| n == nt).map_or_else(Span::call_site, |(_, span)| *span)
    }

    /// The method a production has: `snake(rule)` for a rule's only
    /// production, `snake(rule)_snake(label)` for the others, a group's
    /// with its own name between; where its name is written, and how a
    /// refusal says which production it is.
    fn method(&self, r: u32) -> (String, String, Span) {
        let a = self.lhs(r);
        let rule = self.origin[a as usize].0;
        let label = self.plan.rule_prod(r).expect("a production");
        if self.class[a as usize] == Class::Action {
            let action = self.spans.lowered.sugar.iter().find_map(|s| match (&s.nt, &s.item) {
                (nt, parso_dsl::grammar::Item::Action(action)) if *nt == self.plan.nonterminals()[a as usize] => Some(action),
                _ => None,
            }).expect("an action nonterminal has its name");
            return (snake(&action.name), format!("action `{}`", action.name), self.action_span(a));
        }
        let (name, said) = match self.class[a as usize] {
            Class::Group => (
                format!("{}_{}_{}", snake(rule), self.mids[a as usize], snake(label)),
                format!("the group `{}` of rule `{rule}`, alternative `{label}`", self.mids[a as usize]),
            ),
            _ if self.rules_of[a as usize].len() == 1 && label.is_empty() => (snake(rule), format!("rule `{rule}`")),
            _ => (format!("{}_{}", snake(rule), snake(label)), format!("rule `{rule}`'s production `{label}`")),
        };
        let span = match label.is_empty() {
            true => self.spans.rules.iter().find(|(n, _)| n == rule).map_or_else(Span::call_site, |(_, s)| *s),
            false => self.spans.labels.iter().find(|(l, _)| l == label).map_or_else(Span::call_site, |(_, s)| *s),
        };
        (name, said, span)
    }

    /// The type of one nonterminal's value.
    fn ty(&self, a: u32, via: Via) -> TokenStream2 {
        match self.class[a as usize] {
            Class::Rule | Class::Group | Class::Action => {
                let t = self.types[a as usize].as_ref().expect("a rule, group or action has a type");
                match via {
                    Via::S => quote! { S::#t },
                    Via::Self_ => quote! { Self::#t },
                }
            }
            Class::Opt => {
                let some = self.syms(self.rule_named(a, "some"));
                let body = self.seq_ty(&some, via);
                quote! { ::core::option::Option<#body> }
            }
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => {
                let item = self.list_item(a);
                let body = self.seq_ty(&item, via);
                quote! { ::std::vec::Vec<#body> }
            }
            Class::Silent => quote! { () },
            Class::Tier => unreachable!("a tier is named by its rule"),
        }
    }

    /// What a production's symbols carry: the symbol's place, its type and
    /// the frame's field.
    fn carriers_of(&self, r: u32) -> Vec<(usize, TokenStream2, Ident)> {
        self.syms(r)
            .iter()
            .enumerate()
            .filter_map(|(d, sym)| self.sym_ty(sym, Via::S).map(|t| (d, t, format_ident!("v{d}"))))
            .collect()
    }

    fn is_list(&self, a: u32) -> bool {
        matches!(self.class[a as usize], Class::Rep | Class::Sep | Class::Tail | Class::Trail)
    }

    /// Whether a list's production ends in the list or its tail.
    fn continues(&self, a: u32, syms: &[PlanSym]) -> bool {
        self.is_list(a)
            && match (self.class[a as usize], syms.last()) {
                (Class::Sep, Some(PlanSym::Nt(b))) => self.class[*b as usize] == Class::Tail,
                (_, Some(PlanSym::Nt(b))) => *b == a,
                _ => false,
            }
    }

    /// A carrier's value as its production's method takes it: a finished
    /// list turned right way round.
    fn finished(&self, r: u32, d: usize, v: TokenStream2) -> TokenStream2 {
        match self.syms(r)[d] {
            PlanSym::Nt(b) if matches!(self.class[b as usize], Class::Rep | Class::Sep | Class::Trail) => quote! { { let mut l = #v; l.reverse(); l } },
            _ => v,
        }
    }

    fn tuple(parts: Vec<TokenStream2>) -> TokenStream2 {
        match parts.len() {
            0 => quote! { () },
            1 => parts.into_iter().next().expect("one"),
            _ => quote! { (#(#parts),*) },
        }
    }

    /// What a production makes of its carriers' values, by the carriers'
    /// order: its method's, or the sugar's constructor.
    fn value(&self, r: u32, taken: &[TokenStream2]) -> syn::Result<TokenStream2> {
        let a = self.lhs(r);
        let (syms, class, carriers) = (&self.syms(r), self.class[a as usize], &self.carriers_of(r));
        let n = syms.len();
        assert_eq!(carriers.len(), taken.len(), "a value a carrier");
        // The carriers by their place, as they are taken.
        let by_place: Vec<(usize, TokenStream2)> = carriers.iter().zip(taken).map(|((d, _, _), v)| (*d, self.finished(r, *d, v.clone()))).collect();
        let range = |range: std::ops::Range<usize>| -> Vec<TokenStream2> {
            by_place.iter().filter(|(d, _)| range.contains(d) && !self.is_silent(&syms[*d])).map(|(_, v)| v.clone()).collect()
        };
        Ok(match class {
            Class::Silent => quote! { ::core::result::Result::Ok(()) },
            Class::Rule | Class::Group | Class::Action => {
                let args = range(0..n);
                let (name, _, at) = self.method(r);
                let m = ident(&name, at)?;
                quote! { <S as Semantics<'i>>::#m(&mut *state, span, #(#args),*) }
            }
            Class::Opt => {
                let some = self.syms(self.rule_named(a, "some"));
                match (self.any_carrier(&some), n == 0) {
                    (_, true) => quote! { ::core::result::Result::Ok(::core::option::Option::None) },
                    (false, false) => quote! { ::core::result::Result::Ok(::core::option::Option::Some(())) },
                    (true, false) => {
                        let body = Self::tuple(range(0..n));
                        quote! { ::core::result::Result::Ok(::core::option::Option::Some(#body)) }
                    }
                }
            }
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => {
                let on = self.continues(a, syms);
                let end = if on { n - 1 } else { n };
                let rest = on.then(|| range(n - 1..n).into_iter().next().expect("the list continues in its last symbol"));
                match (n == 0, rest) {
                    (true, _) => quote! { ::core::result::Result::Ok(::std::vec::Vec::new()) },
                    (false, None) => {
                        let body = Self::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok(::std::vec![#body]) }
                    }
                    (false, Some(rest)) => {
                        let body = Self::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok({ let mut l = #rest; l.push(#body); l }) }
                    }
                }
            }
            Class::Tier => unreachable!("a tier's productions are not descended"),
        })
    }

    fn sym_ty(&self, sym: &PlanSym, via: Via) -> Option<TokenStream2> {
        match *sym {
            PlanSym::Term(col) => matches!(self.plan.term(col), ExpectedTerm::Term(Term::Payload(_))).then(|| quote! { &'i Text }),
            PlanSym::Nt(b) => Some(self.ty(b, via)),
        }
    }

    /// `()`, `T` or `(T, U, …)` for the symbols that carry something.
    fn seq_ty(&self, syms: &[PlanSym], via: Via) -> TokenStream2 {
        let tys: Vec<_> = syms.iter().filter(|s| !self.is_silent(s)).filter_map(|s| self.sym_ty(s, via)).collect();
        match tys.len() {
            0 => quote! { () },
            1 => tys.into_iter().next().expect("one"),
            _ => quote! { (#(#tys),*) },
        }
    }

    /// The trait: an associated type per rule, group and action, a method
    /// per production or action, each with its span and its carriers.
    fn trait_items(&self) -> syn::Result<(Vec<TokenStream2>, Vec<TokenStream2>)> {
        let mut types = Vec::new();
        let mut methods = Vec::new();
        for a in 0..self.n as u32 {
            let Some(t) = &self.types[a as usize] else { continue };
            let rule = self.origin[a as usize].0;
            let doc = match self.class[a as usize] {
                Class::Rule => format!("The value of rule `{rule}`."),
                Class::Action => {
                    let action = self.spans.lowered.sugar.iter().find_map(|s| match (&s.nt, &s.item) {
                        (nt, parso_dsl::grammar::Item::Action(action)) if *nt == self.plan.nonterminals()[a as usize] => Some(action),
                        _ => None,
                    }).expect("an action nonterminal has its name");
                    format!("The output of action `{}`.", action.name)
                }
                _ => format!("The value of the group `{}` in rule `{rule}`.", self.mids[a as usize]),
            };
            types.push(quote! { #[doc = #doc] type #t; });
        }
        for r in 1..self.plan.rules() as u32 {
            if self.is_next(r) {
                continue;
            }
            let a = self.lhs(r);
            if !self.is_enum(a) {
                continue;
            }
            let (name, said, span) = self.method(r);
            let m = ident(&name, span)?;
            let args: Vec<_> = self
                .syms(r)
                .iter()
                .filter(|s| !self.is_silent(s))
                .filter_map(|s| self.sym_ty(s, Via::Self_))
                .enumerate()
                .map(|(d, t)| (format_ident!("a{d}"), t))
                .map(|(v, t)| quote! { #v: #t })
                .collect();
            let ret = &self.types[a as usize];
            let ret = ret.as_ref().expect("a rule, group or action has a type");
            let doc = match self.class[a as usize] {
                Class::Action => format!("{said}: runs when the prefix before it is complete, consuming what that prefix carries, in order, with its span."),
                _ => format!("{said}: complete where its last token ends, with where it stood and what its symbols carry, in order."),
            };
            methods.push(quote! {
                #[doc = #doc]
                fn #m(&mut self, span: Span, #(#args),*) -> ::core::result::Result<Self::#ret, Self::Error>;
            });
        }
        Ok((types, methods))
    }

    /// The fold: one value stack per nonterminal, each value beside the
    /// offset it started at, since a reduction says only where it ended.
    /// The state is not among them: the fold and the session give it to
    /// each reduction, so it is the caller's wherever a step ended.
    fn fold_actions(&self, nesting: Option<u32>, runtime: &TokenStream2) -> syn::Result<FoldOut> {
        let stacks: Vec<Ident> = (0..self.n as u32).filter(|&a| self.class[a as usize] != Class::Tier).map(stack).collect();
        let stack_fields: Vec<TokenStream2> = (0..self.n as u32)
            .filter(|&a| self.class[a as usize] != Class::Tier)
            .map(|a| {
                let (s, t) = (stack(a), self.ty(a, Via::S));
                quote! { #s: ::std::vec::Vec<(u32, #t)>, }
            })
            .collect();
        let pop_depth = nesting.map(|_| quote! { deep = deep.max(depths.pop().expect("one depth per value")); });

        let mut arms = Vec::new();
        let mut actions = Vec::new();
        for r in 1..self.plan.rules() as u32 {
            let a = self.lhs(r);
            let syms = self.syms(r);
            let (id, s, act) = (r as u16, stack(a), action(r));
            if self.is_next(r) {
                arms.push(quote! { #id => self.#act(end, state), });
                actions.push(quote! {
                    /// A tier's value is the next tier's: nothing to make.
                    #[inline]
                    fn #act(&mut self, _end: u32, _state: &mut S) -> ::core::result::Result<(), Error<S::Error>> {
                        ::core::result::Result::Ok(())
                    }
                });
                continue;
            }
            // Right to left: the values come off their stacks in that
            // order, and a token's index is counted back from the
            // reduction's end.
            let is_list = matches!(self.class[a as usize], Class::Rep | Class::Sep | Class::Tail | Class::Trail);
            // `more: … self` in a repetition or a tail, `some: item tail`
            // in a list: the symbol the list continues in.
            let continues = is_list
                && match (self.class[a as usize], syms.last()) {
                    (Class::Sep, Some(PlanSym::Nt(b))) => self.class[*b as usize] == Class::Tail,
                    (_, Some(PlanSym::Nt(b))) => *b == a,
                    _ => false,
                };
            let mut takes = Vec::new();
            let mut vals: Vec<Option<Ident>> = vec![None; syms.len()];
            for (d, sym) in syms.iter().enumerate().rev() {
                match *sym {
                    PlanSym::Term(col) => {
                        takes.push(quote! { pos -= 1; });
                        if matches!(self.plan.term(col), ExpectedTerm::Term(Term::Payload(_))) {
                            let v = format_ident!("v{d}");
                            // Said without a panic it could raise: a method
                            // that does not look at the text has none of it left.
                            takes.push(quote! {
                                let #v: &'i Text = spans
                                    .get(pos as usize)
                                    .and_then(|&(s, e)| input.get(s as usize..e as usize))
                                    .unwrap_or_default();
                            });
                            vals[d] = Some(v);
                        }
                    }
                    PlanSym::Nt(b) => {
                        let (v, s, start) = (format_ident!("v{d}"), stack(b), format_ident!("start{d}"));
                        takes.push(quote! {
                            let (#start, #v) = #s.pop().expect("a child is reduced before its parent");
                            pos = #start;
                            #pop_depth
                        });
                        if self.class[b as usize] != Class::Silent {
                            vals[d] = Some(v);
                        }
                    }
                }
            }
            // A value as its holder keeps it: a list built back to front,
            // as the reductions come, turned round once.
            let finished = |d: usize| -> TokenStream2 {
                let v = vals[d].as_ref().expect("a carrier");
                match syms[d] {
                    PlanSym::Nt(b) if matches!(self.class[b as usize], Class::Rep | Class::Sep | Class::Trail) => {
                        quote! { { let mut l = #v; l.reverse(); l } }
                    }
                    _ => quote! { #v },
                }
            };
            let carriers = |range: std::ops::Range<usize>| -> Vec<TokenStream2> { range.filter(|&d| vals[d].is_some()).map(finished).collect() };
            let tuple = |parts: Vec<TokenStream2>| match parts.len() {
                0 => quote! { () },
                1 => parts.into_iter().next().expect("one"),
                _ => quote! { (#(#parts),*) },
            };
            // What the production makes, pushed on its nonterminal's
            // stack: a rule's, group's or action's value by its trait method, an
            // option's or a list's by the sugar's own constructor.
            let push = match self.class[a as usize] {
                Class::Rule | Class::Group | Class::Action => {
                    let args = carriers(0..syms.len());
                    let (name, _, span) = self.method(r);
                    let m = ident(&name, span)?;
                    quote! {
                        let v = <S as Semantics<'i>>::#m(&mut *state, span, #(#args),*).map_err(Error::Semantic)?;
                        #s.push((pos, v));
                    }
                }
                Class::Opt => {
                    let some = self.syms(self.rule_named(a, "some"));
                    let v = match (self.any_carrier(&some), syms.is_empty()) {
                        (_, true) => quote! { ::core::option::Option::None },
                        (false, false) => quote! { ::core::option::Option::Some(()) },
                        (true, false) => {
                            let body = tuple(carriers(0..syms.len()));
                            quote! { ::core::option::Option::Some(#body) }
                        }
                    };
                    quote! { #s.push((pos, #v)); }
                }
                Class::Rep | Class::Sep | Class::Tail | Class::Trail => {
                    // Everything before the continuation is the item: a
                    // tail's separator is there too and carries nothing,
                    // which is checked above.
                    let end = if continues { syms.len() - 1 } else { syms.len() };
                    let rest = continues.then(|| vals[syms.len() - 1].clone().expect("the rest of the list"));
                    let v = match (syms.is_empty(), rest) {
                        (true, _) => quote! { ::std::vec::Vec::new() },
                        (false, None) => {
                            let body = tuple(carriers(0..end));
                            quote! { ::std::vec![#body] }
                        }
                        (false, Some(rest)) => {
                            let body = tuple(carriers(0..end));
                            quote! { { let mut l = #rest; l.push(#body); l } }
                        }
                    };
                    quote! { #s.push((pos, #v)); }
                }
                Class::Silent => quote! { #s.push((pos, ())); },
                Class::Tier => unreachable!("a tier is named by its rule"),
            };
            // An enum is a level of the tree; a list or an option is in
            // its holder's.
            let bump = u32::from(self.is_enum(a) && self.class[a as usize] != Class::Action);
            let close_depth = nesting.map(|limit| {
                let limit_us = limit as usize;
                quote! {
                    let Some(deep) = deep.checked_add(#bump) else {
                        let offset = spans.get(end.saturating_sub(1) as usize).map_or(input.len(), |&(from, _)| from as usize);
                        return ::core::result::Result::Err(Error::Syntax(
                            #runtime::error::Error::limit(offset, "nesting", #limit_us),
                        ));
                    };
                    depths.push(deep);
                    if deep > #limit {
                        let offset = spans.get(end.saturating_sub(1) as usize).map_or(input.len(), |&(from, _)| from as usize);
                        return ::core::result::Result::Err(Error::Syntax(
                            #runtime::error::Error::limit(offset, "nesting", #limit_us),
                        ));
                    }
                }
            });
            let open_depth = nesting.map(|_| quote! { let mut deep = 0u32; });
            let depths_field = nesting.map(|_| quote! { depths, });
            let (rule, label) = (self.origin[a as usize].0, self.plan.rule_prod(r).expect("a production"));
            let doc = match self.class[a as usize] {
                Class::Action => String::from("A positioned action is complete, its prefix's last token the one before `end`."),
                _ => format!("`{rule}`'s production `{label}` is complete, its last token the one before `end`."),
            };
            actions.push(quote! {
                #[doc = #doc]
                #[inline]
                fn #act(&mut self, end: u32, state: &mut S) -> ::core::result::Result<(), Error<S::Error>> {
                    let Self { input, spans, #depths_field #(#stacks),*, .. } = self;
                    let (input, spans): (&'i Text, &[(u32, u32)]) = (*input, spans.of());
                    let mut pos = end;
                    #open_depth
                    #(#takes)*
                    // `SpanRepr::of_tokens`, said without a panic it could raise, so
                    // that a method which does not look at the span has none of it left.
                    let after = if end == 0 { 0 } else { spans.get(end as usize - 1).map_or(0, |s| s.1) };
                    let span: Span = if pos < end {
                        Span::new(spans.get(pos as usize).map_or(0, |s| s.0), after)
                    } else {
                        Span::new(after, after)
                    };
                    #push
                    #close_depth
                    ::core::result::Result::Ok(())
                }
            });
            arms.push(quote! { #id => self.#act(end, state), });
        }
        Ok(FoldOut { stacks, stack_fields, arms, actions })
    }

    /// What may start each nonterminal and whether it may be nothing: a
    /// fixed point over the productions, as the plan's FIRST sets are.
    fn firsts(&self) -> (Vec<BTreeSet<u32>>, Vec<bool>) {
        let mut first: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); self.n];
        let mut nullable = vec![false; self.n];
        loop {
            let mut changed = false;
            for r in 1..self.plan.rules() as u32 {
                if self.is_next(r) {
                    continue;
                }
                let a = self.lhs(r) as usize;
                let mut nothing = true;
                for sym in self.syms(r) {
                    match sym {
                        PlanSym::Term(c) => {
                            changed |= first[a].insert(c);
                            nothing = false;
                            break;
                        }
                        PlanSym::Nt(b) => {
                            let of = first[b as usize].clone();
                            let before = first[a].len();
                            first[a].extend(of);
                            changed |= first[a].len() != before;
                            if !nullable[b as usize] {
                                nothing = false;
                                break;
                            }
                        }
                    }
                }
                if nothing && !nullable[a] {
                    nullable[a] = true;
                    changed = true;
                }
            }
            if !changed {
                return (first, nullable);
            }
        }
    }

    /// What may follow each nonterminal: a fixed point over the
    /// productions, the end of input following the start rule.
    fn follows(&self, first: &[BTreeSet<u32>], nullable: &[bool]) -> Vec<BTreeSet<u32>> {
        let mut follow: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); self.n];
        follow[self.start as usize].insert(self.plan.eof_col());
        loop {
            let mut changed = false;
            for r in 1..self.plan.rules() as u32 {
                if self.is_next(r) {
                    continue;
                }
                let (a, syms) = (self.lhs(r), self.syms(r));
                for d in 0..syms.len() {
                    let PlanSym::Nt(b) = syms[d] else { continue };
                    let mut rest = BTreeSet::new();
                    let mut nothing = true;
                    for sym in &syms[d + 1..] {
                        match *sym {
                            PlanSym::Term(c) => {
                                rest.insert(c);
                                nothing = false;
                                break;
                            }
                            PlanSym::Nt(x) => {
                                rest.extend(first[x as usize].iter().copied());
                                if !nullable[x as usize] {
                                    nothing = false;
                                    break;
                                }
                            }
                        }
                    }
                    if nothing {
                        rest.extend(follow[a as usize].iter().copied());
                    }
                    let into = &mut follow[b as usize];
                    let before = into.len();
                    into.extend(rest);
                    changed |= into.len() != before;
                }
            }
            if !changed {
                return follow;
            }
        }
    }

    /// The descent through the productions, for a grammar one token
    /// decides: a frame kind a production, the walk that reads one symbol
    /// or closes one production per turn, the `Parser` over it and the
    /// batch. Each production's method runs where the LR walk makes its
    /// reduction, by the schedule: a rule of one symbol as its symbol is
    /// taken, before the next token is looked at, and any other once the
    /// lookahead it is reduced on is there. A child that closes puts its
    /// value into its parent's frame once; a production of no symbol, and
    /// one of a single terminal that the walk makes in its shift's landing,
    /// is closed in its parent's own turn with no frame of its own; a list
    /// is built back to front as the reductions come, as the fold builds
    /// it, and turned round by its holder.
    fn frames(&self, schedule: &Schedule, runtime: &TokenStream2, nesting: Option<u32>) -> syn::Result<FramesOut> {
        Frames::new(self, schedule, runtime, nesting)?.emit()
    }

    /// The module and its entry points: the trait, the error, `parse`,
    /// `parse_tokens`, `parse_tokens_by_tape` and `fold`, and the
    /// `Build` the fold runs, which is the storage of `Parser`, the same
    /// parse as a session — or, where one token decides every
    /// production, the descent through frames.
    fn entry_points(
        &self,
        runtime: &TokenStream2,
        tokens: &syn::Path,
        ignored: &[Ident],
        nesting: Option<u32>,
        types: &[TokenStream2],
        methods: &[TokenStream2],
        fold: &FoldOut,
        frames: Option<&FramesOut>,
    ) -> TokenStream2 {
        let FoldOut { stacks, stack_fields, arms, actions } = fold;
        assert!(self.class[self.start as usize] == Class::Rule, "a grammar starts at a rule it names");
        let root_stack = stack(self.start);
        let start_ty = self.types[self.start as usize].as_ref().expect("the start is a rule");
        let grammar = self.origin[self.start as usize].0;
        let type_list = self
            .types
            .iter()
            .flatten()
            .map(|t| format!("`{}`", t))
            .collect::<Vec<_>>()
            .join(", ");
        // The positioned actions' rules, by a tape's id: a session
        // pauses after each of them, and after no other reduction.
        let action_ids: Vec<u16> = (1..self.plan.rules() as u32)
            .filter(|&r| self.is_commit(r))
            .map(|r| r as u16)
            .collect();
        let is_action = match action_ids.as_slice() {
            [] => quote! { let _ = rule; false },
            ids => quote! { ::core::matches!(rule.0, #(| #ids)*) },
        };

        // `nesting N;`: a tree too deep is the parse's error, with
        // nothing expected: the token it is at ends the production that
        // was a level too many.
        let too_deep_said = nesting.map(|limit| {
            let limit = limit as usize;
            quote! {
                if e.expected.is_empty() {
                    return Error::Syntax(#runtime::error::Error::limit(offset, "nesting", #limit));
                }
            }
        });
        // A mode the input ended inside, as the whole scan refuses one:
        // with `ignore`, one mode is whole where the token before the end
        // is one no rule sees, a comment nothing ends; without, the
        // lexer's own `structural` refuses any, and says it as it does.
        let open_refused = if ignored.is_empty() {
            quote! {
                (open > 0).then(|| {
                    Error::Syntax(#runtime::syntax::Lexing::into_syntax(
                        #runtime::modes::ModedLexError::Unclosed { depth: open },
                        end,
                    ))
                })
            }
        } else {
            quote! {
                let ignored = {
                    #[allow(unused_imports)]
                    use super::super::*;
                    |kind: u8| #(kind == #tokens::#ignored)||*
                };
                (open > 1 || (open == 1 && !last.is_some_and(ignored))).then(|| {
                    Error::Syntax(#runtime::error::Error::unclosed(
                        end,
                        if open == 1 { ::std::string::String::from("1 mode") } else { ::std::format!("{open} modes") },
                        ::core::option::Option::None,
                    ))
                })
            }
        };
        // `ignore`: the tokens no rule sees go before the parse, the two
        // lists kept in step.
        let keep_seen = if ignored.is_empty() {
            TokenStream2::new()
        } else {
            quote! {
                /// The tokens no rule sees out of `scan`, the two lists
                /// kept in step.
                fn __parso_keep_seen(scan: &mut self::lexed::Scanned) {
                    let ignored = {
                        #[allow(unused_imports)]
                        use super::super::*;
                        |kind: u8| #(kind == #tokens::#ignored)||*
                    };
                    let mut kept = 0usize;
                    for at in 0..scan.kinds.len() {
                        let kind = scan.kinds[at];
                        if !ignored(kind) {
                            scan.kinds[kept] = kind;
                            scan.spans[kept] = scan.spans[at];
                            kept += 1;
                        }
                    }
                    scan.kinds.truncate(kept);
                    scan.spans.truncate(kept);
                }
            }
        };
        let keep_chunk = (!ignored.is_empty()).then(|| quote! { __parso_keep_seen(&mut self.chunk); });
        let scan = if ignored.is_empty() {
            quote! {
                let scanned = {
                    #[allow(unused_imports)]
                    use super::super::*;
                    #tokens::structural(input)
                };
                let scan = match scanned {
                    ::core::result::Result::Ok(scan) => scan,
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(Error::Syntax(
                            #runtime::syntax::Lexing::into_syntax(e, input.len()),
                        ));
                    }
                };
            }
        } else {
            // A comment may be the last thing there is, with nothing to
            // end it: an input that ends inside one mode, its last token
            // one no rule sees, is whole. What else is open the rules find.
            quote! {
                let scanned = {
                    #[allow(unused_imports)]
                    use super::super::*;
                    #tokens::structural_open(input)
                };
                let (mut scan, open) = match scanned {
                    ::core::result::Result::Ok(scan) => scan,
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(Error::Syntax(
                            #runtime::syntax::Lexing::into_syntax(e, input.len()),
                        ));
                    }
                };
                if let ::core::option::Option::Some(e) = __parso_open_refused(open, scan.kinds.last().copied(), input.len()) {
                    return ::core::result::Result::Err(e);
                }
                __parso_keep_seen(&mut scan);
            }
        };
        let (depth_fields, depth_news, depth_clear) = match nesting {
            Some(_) => (
                quote! { depths: ::std::vec::Vec<u32>, },
                quote! { depths: ::std::vec::Vec::new(), },
                quote! { self.depths.clear(); },
            ),
            None => (TokenStream2::new(), TokenStream2::new(), TokenStream2::new()),
        };
        let nesting_said = nesting.map_or_else(String::new, |limit| format!(" Past `nesting {limit};` it is refused where the tree is too deep."));
        let by_tape_doc = format!(
            "Parses tokens with the semantics: `kinds` decide the parse, `spans` find each \
             payload's text in `input`, and each production or positioned action's method \
             runs once, where it reduces. The error is the grammar's, its `pos` an index into `kinds`, \
             or the method's own.{nesting_said}"
        );
        let start_said = format!("the start rule `{grammar}`'s value, `S::{start_ty}`");
        let parse_doc = format!(
            "Parses `input` with the semantics: the lexer named by `tokens`, then \
             [`parse_tokens`], into {start_said}. Lexing and syntax failures are \
             [`Error::Syntax`]. Actions already run before a syntax error are not rolled back."
        );
        let type_doc = match types.is_empty() {
            true => String::from("Its types are none."),
            false => format!("Its types are {type_list}."),
        };
        let trait_doc = format!(
            "The semantics of `{grammar}`: implement this over your own state and pass it to \
             [`parse`]. Every method takes the state by `&mut`, the production's or completed \
             action prefix's span, and what it consumes, in order: a rule's or earlier action's \
             value, a payload terminal's text, an `Option`, a `Vec` in input order. An exact \
             terminal is nothing. An action's output replaces its consumed prefix in the \
             enclosing production."
        );
        let root_doc = format!("the start rule `{grammar}`'s value, `S::{start_ty}`.");
        // The session and the batch: the LR walk's, or the descent's.
        let (store_ty, session, batch) = match frames {
            ::core::option::Option::None => (
                quote! { Build },
                quote! {
                /// A parse with the semantics in progress, its caller's to
                /// keep from one token to the next: the grammar's LR walk
                /// with its stack of states, the value stacks the
                /// productions are built on, and the first finding made.
                /// It holds the input and its tokens' spans; the state is
                /// given to each step, so it is the caller's to read at
                /// every stop.
                ///
                /// A step stops after each positioned action, once its
                /// method has run and its value is on its stack:
                /// [`Progress::Output`] is where the state is complete up
                /// to that action, and the step after, given
                /// [`Input::Pending`], goes on from there without running
                /// it again. Every other reduction goes on inside a step.
                ///
                /// A method's error stops the parse there, as [`parse`]
                /// would have returned it, and nothing after it runs. The
                /// batch [`parse_tokens`] walks on past a finding to let a
                /// syntax error take priority; a session says the finding
                /// at once.
                ///
                /// A session made by [`new`] is given its tokens by
                /// [`advance`](Parser::advance), one call each; one made by
                /// [`scan`](Parser::scan) scans the resident input itself,
                /// a chunk at a time by the lexer's `TokenSource`, and is
                /// driven by [`advance_scan`](Parser::advance_scan) alone,
                /// which gives the walk its tokens and its end and resumes
                /// it after a stop. That is incremental scanning of a
                /// whole, resident input, not a bounded stream: the walk's
                /// tokens and the spans are kept as [`new`]'s are.
                /// [`reset_scan`](Parser::reset_scan) turns either into a
                /// scanning one; [`reset`](Parser::reset) into one given
                /// its tokens.
                ///
                /// The parser is reused by [`reset`](Parser::reset) and
                /// [`reset_scan`](Parser::reset_scan), which keep the
                /// stacks' room. It keeps nothing in any storage but
                /// itself: it is a value, where the caller keeps it. The
                /// batch entry points keep their own walk, which stops at
                /// nothing; the values, the reductions and the errors are
                /// the same ones.
                pub struct Parser<'i, 's, S: Semantics<'i>> {
                    lr: super::Parser,
                    build: Build<'i, 's, S>,
                    status: Status,
                    /// The first finding: a method's error, the nesting
                    /// limit, or the walk's refusal; kept until taken.
                    first: ::core::option::Option<Error<S::Error>>,
                    /// The resident input's scanner, where the session
                    /// scans its own tokens; nothing where they are given.
                    scan: ::core::option::Option<Scan<'i>>,
                }



                impl<'i, 's, S: Semantics<'i>> Parser<'i, 's, S> {
                    /// A session at the start of `input`, whose tokens
                    /// this lexer found at `spans`, with room for a stack
                    /// of 64 states: its tokens are [`advance`](Parser::advance)'s
                    /// to give, one call each.
                    pub fn new(input: &'i Text, spans: &'s [(u32, u32)]) -> Parser<'i, 's, S> {
                        Parser {
                            lr: super::Parser::new(),
                            build: Build::new(input, spans),
                            status: Status::Going,
                            first: ::core::option::Option::None,
                            scan: ::core::option::Option::None,
                        }
                    }

                    /// A session at the start of `input`, whose tokens
                    /// this lexer found at `spans`, the session's own as a
                    /// [`new`](Parser::new) session's are its caller's: a
                    /// reader that keeps the session in itself with the
                    /// tokens' kinds, and holds nothing it could lend it,
                    /// makes one this way. The spans are read as [`new`]'s
                    /// are, and [`span_at`](Parser::span_at) reads them.
                    pub fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>) -> Parser<'i, 'static, S> {
                        Parser {
                            lr: super::Parser::new(),
                            build: Build::owned(input, spans),
                            status: Status::Going,
                            first: ::core::option::Option::None,
                            scan: ::core::option::Option::None,
                        }
                    }

                    /// A session at the start of the resident `input` that
                    /// scans its own tokens, a chunk at a time by the
                    /// lexer's `TokenSource`, and keeps their spans as it
                    /// gives them: driven by [`advance_scan`](Parser::advance_scan),
                    /// which needs no [`Input`]. The input is whole and
                    /// resident: this is incremental scanning of it, not
                    /// a bounded stream, and the walk's tokens and the
                    /// spans are kept as [`new`](Parser::new)'s are.
                    pub fn scan(input: &'i Text) -> Parser<'i, 's, S> {
                        Parser {
                            lr: super::Parser::new(),
                            build: Build::scan(input),
                            status: Status::Going,
                            first: ::core::option::Option::None,
                            scan: ::core::option::Option::Some(Scan::new(input)),
                        }
                    }

                    /// Back to the start of another input, to parse it
                    /// with the same session given its tokens: the values
                    /// on the stacks are dropped, the stacks' room kept, a
                    /// finding or a root not taken forgotten, and a
                    /// scanner the session had is dropped.
                    pub fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                        self.lr.reset();
                        self.build.reset(input, spans);
                        self.status = Status::Going;
                        self.first = ::core::option::Option::None;
                        self.scan = ::core::option::Option::None;
                    }

                    /// Back to the start of another resident input, to be
                    /// scanned by the same session: the scanner, the
                    /// chunk's buffers, the stacks and their room are
                    /// kept, the values on them dropped, a finding or a
                    /// root not taken forgotten. A session given its
                    /// tokens becomes one that scans.
                    pub fn reset_scan(&mut self, input: &'i Text) {
                        self.lr.reset();
                        self.build.reset_scan(input);
                        self.status = Status::Going;
                        self.first = ::core::option::Option::None;
                        match &mut self.scan {
                            ::core::option::Option::Some(scan) => scan.reset(input),
                            ::core::option::Option::None => self.scan = ::core::option::Option::Some(Scan::new(input)),
                        }
                    }

                    /// Where the parser is: the index, among the tokens it
                    /// has been given, of the one it looks at, which moves
                    /// on by one with every shift. The token to give next
                    /// is `kinds[position()]`, or the end of input past
                    /// the last.
                    #[inline(always)]
                    pub fn position(&self) -> usize {
                        self.lr.position()
                    }

                    /// The span of the token at `pos`, as the session holds
                    /// it: its start and end in the input, [`new`](Parser::new)'s
                    /// as the caller gave them and [`owned`](Parser::owned)'s
                    /// as the session keeps them. `None` past the last.
                    #[inline(always)]
                    pub fn span_at(&self, pos: usize) -> ::core::option::Option<(u32, u32)> {
                        self.build.spans.of().get(pos).copied()
                    }

                    /// Takes `input` for the token at
                    /// [`position`](Parser::position) and goes on until the
                    /// parse has one thing to say, each reduction's method
                    /// run over `state` as it reduces:
                    ///
                    /// * [`Progress::NeedInput`]: the token given was
                    ///   shifted, or there was none to give and none kept:
                    ///   the token at `position` is needed to go on.
                    /// * [`Progress::Output`]: a positioned action's method
                    ///   ran, its value on its stack. [`Input::Pending`]
                    ///   goes on from there.
                    /// * [`Progress::Finished`]: the input is accepted;
                    ///   the root is [`take_root`](Parser::take_root)'s.
                    /// * [`Progress::Error`]: a method refused, or the
                    ///   token at `position` is refused; the error is
                    ///   [`error`](Parser::error)'s to observe and
                    ///   [`take_error`](Parser::take_error)'s to take.
                    ///
                    /// A token or the end of input is taken only when the
                    /// parse has asked for input, nothing being kept: given
                    /// otherwise, this panics. Once the parse is finished
                    /// or has refused, it takes nothing and says
                    /// [`Progress::Finished`] or [`Progress::Error`] again.
                    pub fn advance(&mut self, input: Input, state: &mut S) -> Progress {
                        if let Status::Refused = self.status {
                            return Progress::Error;
                        }
                        let Self { lr, build, status, first, .. } = self;
                        // A finding pauses the walk, which then refuses for good, so
                        // no reduction is asked for after one: nothing runs past it.
                        let said = lr.advance(input, &mut |rule, end| {
                            match build.reduce(rule, end, &mut *state) {
                                ::core::result::Result::Err(e) => {
                                    *first = ::core::option::Option::Some(e);
                                    super::Control::Pause
                                }
                                ::core::result::Result::Ok(()) if __parso_is_action(rule) => super::Control::Pause,
                                ::core::result::Result::Ok(()) => super::Control::Continue,
                            }
                        });
                        match said {
                            super::Progress::NeedInput => Progress::NeedInput,
                            super::Progress::Output => match first.is_some() {
                                true => {
                                    *status = Status::Refused;
                                    Progress::Error
                                }
                                false => Progress::Output,
                            },
                            super::Progress::Finished => {
                                *status = Status::Finished;
                                Progress::Finished
                            }
                            super::Progress::Error(e) => {
                                // The walk's refusal, said over the tokens it was given as the batch says one.
                                *first = ::core::option::Option::Some(__parso_syntax(build.input, build.spans.of(), &lr.kinds, e));
                                *status = Status::Refused;
                                Progress::Error
                            }
                        }
                    }

                    /// One step over the resident input, [`advance`](Parser::advance)
                    /// with the input given for the caller: the scanner's
                    /// next token, a chunk at a time, the end of input once
                    /// the last is given, and [`Input::Pending`] after an
                    /// [`Progress::Output`]. What it says is
                    /// [`advance`](Parser::advance)'s: a stop after a
                    /// positioned action, the end, or an error, which the
                    /// scanner's own is too: a token the lexer refused, or
                    /// a mode the input ended inside, said once the tokens
                    /// before it were given, so that the actions over them
                    /// were run and are not run again. [`Progress::NeedInput`]
                    /// is never said: the walk asks for a token only where
                    /// there is one to give.
                    ///
                    /// # Panics
                    /// If the session was made by [`new`](Parser::new) or
                    /// [`reset`](Parser::reset), which give it its tokens
                    /// instead: [`scan`](Parser::scan) or
                    /// [`reset_scan`](Parser::reset_scan) make one that
                    /// scans.
                    pub fn advance_scan(&mut self, state: &mut S) -> Progress {
                        if let Status::Refused = self.status {
                            return Progress::Error;
                        }
                        loop {
                            let input = {
                                let Self { scan, build: store, status, first, .. } = self;
                                let scan = scan.as_mut().expect("a session made by `new` is given its tokens; `scan` makes one that scans its own");
                                if ::core::mem::take(&mut scan.paused) {
                                    Input::Pending
                                } else {
                                    match scan.next(store) {
                                        ::core::result::Result::Ok(input) => input,
                                        ::core::result::Result::Err(e) => {
                                            *status = Status::Refused;
                                            *first = ::core::option::Option::Some(e);
                                            return Progress::Error;
                                        }
                                    }
                                }
                            };
                            let said = self.advance(input, state);
                            if let Progress::Output = said {
                                if let ::core::option::Option::Some(scan) = &mut self.scan {
                                    scan.paused = true;
                                }
                            }
                            if let Progress::NeedInput = said {
                                continue;
                            }
                            return said;
                        }
                    }

                    /// The batch's reduction: the first finding is kept,
                    /// and the walk goes on through every reduction to the
                    /// end, where a syntax error takes priority over it;
                    /// no other method runs after a finding.
                    #[inline]
                    fn find(&mut self, rule: #runtime::lr::RuleId, end: u32, state: &mut S) {
                        if self.first.is_none() {
                            self.first = self.build.reduce(rule, end, state).err();
                        }
                    }

                    /// The start rule's value, the input being accepted, taken
                    /// once after [`Progress::Finished`]:
                    #[doc = #root_doc]
                    ///
                    /// # Panics
                    /// If the input is not accepted, or the root was
                    /// taken.
                    pub fn take_root(&mut self) -> S::#start_ty {
                        ::core::assert!(::core::matches!(self.status, Status::Finished), "the root is taken after `Progress::Finished`");
                        self.build.root()
                    }

                    /// The error the parse ended in, while it is kept here:
                    /// nothing while the parse goes on, and after the error
                    /// was taken.
                    pub fn error(&self) -> ::core::option::Option<&Error<S::Error>> {
                        self.first.as_ref()
                    }

                    /// Takes the error the parse ended in: a method's, or
                    /// the grammar's. Said again by `advance` until
                    /// [`reset`](Parser::reset), but taken once.
                    ///
                    /// # Panics
                    /// If the parse has not ended in an error, or the
                    /// error was taken.
                    pub fn take_error(&mut self) -> Error<S::Error> {
                        ::core::assert!(::core::matches!(self.status, Status::Refused), "an error is taken after `Progress::Error`");
                        self.first.take().expect("the error was taken")
                    }
                }

                },
                quote! {
                /// Parses tokens with the semantics as the LR walk reduces:
                /// the session's storage and reductions over the batch's
                /// reduction sink, which goes on through every reduction
                /// and keeps no token, a session's walk being a stop at
                /// every action. An LR syntax error takes priority over
                /// semantic findings made before it; the state is then
                /// partial and is not rolled back. Nesting follows
                /// reduction order, as it does in [`fold`].
                fn __parso_semantics_tokens<'i, S>(
                    input: &'i Text,
                    spans: &[(u32, u32)],
                    kinds: &[u8],
                    state: &mut S,
                ) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
                where
                    S: Semantics<'i>,
                {
                    let mut session = Parser::new(input, spans);
                    if let ::core::result::Result::Err(e) = super::__parso_reduce_kinds(kinds, &mut |rule, end| session.find(rule, end, state)) {
                        return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, e));
                    }
                    match session.first.take() {
                        ::core::option::Option::Some(e) => ::core::result::Result::Err(e),
                        ::core::option::Option::None => ::core::result::Result::Ok(session.build.root()),
                    }
                }

                },
            ),
            ::core::option::Option::Some(FramesOut { kinds, walk, parser, batch, .. }) => (
                quote! { Walk },
                quote! { #kinds #walk #parser },
                // The batch entry points stay on the LR walk's reductions,
                // as [`fold`] does; the descent's batch is beside them.
                quote! {
                    /// Parses tokens with the semantics as the LR walk reduces,
                    /// over the fold's storage: the same reductions and errors
                    /// as [`fold`]'s tape, with no tape between. An LR syntax
                    /// error takes priority over semantic findings made before
                    /// it; the state is then partial and is not rolled back.
                    /// Nesting follows reduction order, as it does in [`fold`].
                    fn __parso_semantics_tokens<'i, S>(
                        input: &'i Text,
                        spans: &[(u32, u32)],
                        kinds: &[u8],
                        state: &mut S,
                    ) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
                    where
                        S: Semantics<'i>,
                    {
                        let mut build = Build::new(input, spans);
                        let mut first: ::core::option::Option<Error<S::Error>> = ::core::option::Option::None;
                        let found = super::__parso_reduce_kinds(kinds, &mut |rule, end| {
                            if first.is_none() {
                                first = build.reduce(rule, end, state).err();
                            }
                        });
                        if let ::core::result::Result::Err(e) = found {
                            return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, e));
                        }
                        match first.take() {
                            ::core::option::Option::Some(e) => ::core::result::Result::Err(e),
                            ::core::option::Option::None => ::core::result::Result::Ok(build.root()),
                        }
                    }

                    #batch
                },
            ),
        };
        // A scanning session that stops for a token feeds the walk one
        // token a time and pauses the scanner at a stop; one written in
        // regions is fed the chunk's tokens whole and never pauses.
        let (scan_paused, scan_paused_new, scan_paused_reset, scan_next) = match frames {
            ::core::option::Option::Some(f) if f.regions => (TokenStream2::new(), TokenStream2::new(), TokenStream2::new(), TokenStream2::new()),
            _ => (
                quote! {
                    /// The walk stopped at an action and waits for
                    /// [`Input::Pending`]: the next step gives it.
                    paused: bool,
                },
                quote! { paused: false, },
                quote! { self.paused = false; },
                quote! {
                    /// The walk's next input: the next token the scanner
                    /// made, its span kept for the reductions over it, the
                    /// chunk asked for again where it is fed; the end of
                    /// input once the scanner said it came; or the error
                    /// the scanner made, or a mode the input ended inside
                    /// is, each said once the tokens before it were given.
                    fn next<S: Semantics<'i>>(&mut self, store: &mut #store_ty<'i, '_, S>) -> ::core::result::Result<Input, Error<S::Error>> {
                        loop {
                            if self.taken < self.chunk.kinds.len() {
                                let kind = self.chunk.kinds[self.taken];
                                let span = self.chunk.spans[self.taken];
                                self.taken += 1;
                                store.push_span(span);
                                return ::core::result::Result::Ok(Input::Token(kind));
                            }
                            if let ::core::option::Option::Some(depth) = self.ended {
                                return match __parso_open_refused(depth, self.last, store.input.len()) {
                                    ::core::option::Option::Some(e) => ::core::result::Result::Err(e),
                                    ::core::option::Option::None => ::core::result::Result::Ok(Input::Eof),
                                };
                            }
                            // The lexer's own error, in a block of its own: the
                            // path to it imports what is beside the grammar.
                            let said = {
                                #[allow(unused_imports)]
                                use super::super::*;
                                match self.source.next_chunk(&mut self.chunk) {
                                    ::core::result::Result::Ok(#tokens::Chunk::More) => ::core::result::Result::Ok(::core::option::Option::None),
                                    ::core::result::Result::Ok(#tokens::Chunk::End(depth)) => ::core::result::Result::Ok(::core::option::Option::Some(depth)),
                                    ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                                }
                            };
                            match said {
                                ::core::result::Result::Ok(::core::option::Option::Some(depth)) => self.ended = ::core::option::Option::Some(depth),
                                ::core::result::Result::Ok(::core::option::Option::None) => {}
                                ::core::result::Result::Err(e) => {
                                    return ::core::result::Result::Err(Error::Syntax(
                                        #runtime::syntax::Lexing::into_syntax(e, store.input.len()),
                                    ));
                                }
                            }
                            if let ::core::option::Option::Some(&kind) = self.chunk.kinds.last() {
                                self.last = ::core::option::Option::Some(kind);
                            }
                            #keep_chunk
                            self.taken = 0;
                        }
                    }
                },
            ),
        };

        quote! {
            /// The grammar with semantics of the user's: a trait to
            /// implement over any state, the parses that call it, and
            /// [`Parser`], the same parse as a session its caller keeps.
            pub mod semantics {
                #[allow(unused_imports)]
                mod lexed {
                    use super::super::super::*;
                    /// What the lexer named by `tokens` reads: `str`, or
                    /// `[u8]` for a byte lexer.
                    pub type Text = #tokens::Text;
                    /// The lexer's scanner of a resident input, a chunk at
                    /// a time, and what one call fills.
                    pub type Source<'i> = #tokens::TokenSource<'i>;
                    pub type Scanned = #tokens::Structural;
                }
                pub use self::lexed::Text;
                #[doc(no_inline)]
                pub use #runtime::span::Span;
                /// What a [`Parser`] is given for the token at its
                /// position, the grammar's own: the kind of a token, the
                /// end of input, or nothing yet, which goes on from a
                /// pause.
                #[doc(inline)]
                pub use super::Input;

                /// What a parse with semantics refuses: the input's
                /// syntax, as the grammar without semantics refuses it, or
                /// the error a trait method returned. In [`parse`] and
                /// [`parse_tokens`], a syntax error takes priority over
                /// a method's error made before it; nesting is found in
                /// reduction order. Direct actions already run before a
                /// syntax error are not rolled back; [`parse_tokens_by_tape`]
                /// recognizes first. A [`Parser`] says a method's error at
                /// once, and stops there.
                #[derive(Debug, PartialEq, Eq)]
                pub enum Error<E> {
                    Syntax(#runtime::error::Error),
                    Semantic(E),
                }

                impl<E: ::core::fmt::Display> ::core::fmt::Display for Error<E> {
                    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                        match self {
                            Error::Syntax(e) => ::core::fmt::Display::fmt(e, f),
                            Error::Semantic(e) => ::core::fmt::Display::fmt(e, f),
                        }
                    }
                }

                impl<E: ::core::fmt::Debug + ::core::fmt::Display + ::core::error::Error + 'static> ::core::error::Error for Error<E> {
                    fn source(&self) -> ::core::option::Option<&(dyn ::core::error::Error + 'static)> {
                        match self {
                            Error::Syntax(e) => ::core::option::Option::Some(e),
                            Error::Semantic(e) => ::core::option::Option::Some(e),
                        }
                    }
                }

                #[doc = #trait_doc]
                #[doc = #type_doc]
                pub trait Semantics<'i> {
                    /// What a method refuses, as [`Error::Semantic`].
                    type Error;

                    #(#types)*

                    #(#methods)*
                }

                #[doc = #parse_doc]
                pub fn parse<'i, S>(input: &'i Text, state: &mut S) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
                where
                    S: Semantics<'i>,
                {
                    #scan
                    __parso_semantics_tokens(input, &scan.spans, &scan.kinds, state)
                }

                #[doc = #by_tape_doc]
                ///
                /// # Panics
                /// If `spans` and `kinds` differ in length, or `spans` are
                /// not those this lexer produced for `input`.
                pub fn parse_tokens<'i, S>(
                    input: &'i Text,
                    spans: &[(u32, u32)],
                    kinds: &[u8],
                    state: &mut S,
                ) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
                where
                    S: Semantics<'i>,
                {
                    ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                    __parso_semantics_tokens(input, spans, kinds, state)
                }

                /// [`parse_tokens`] by the reduce tape and [`fold`]: the
                /// same semantics in two passes, kept to hold a direct
                /// reduction walk to.
                ///
                /// # Panics
                /// If `spans` and `kinds` differ in length, or `spans` are
                /// not those this lexer produced for `input`.
                #[cold]
                pub fn parse_tokens_by_tape<'i, S>(
                    input: &'i Text,
                    spans: &[(u32, u32)],
                    kinds: &[u8],
                    state: &mut S,
                ) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
                where
                    S: Semantics<'i>,
                {
                    ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                    let mut tape = ::std::vec::Vec::new();
                    super::parse_kinds(kinds, &mut tape).map_err(|e| __parso_syntax::<S::Error>(input, spans, kinds, e))?;
                    fold(input, spans, &tape, state)
                }

                /// What one [`Parser::advance`] said.
                #[derive(Clone, Copy, Debug, PartialEq, Eq)]
                pub enum Progress {
                    /// The token given was shifted, so [`Parser::position`]
                    /// moved on, or there was none to give and none kept:
                    /// the token at the position is needed to go on. Every
                    /// reduction the walk made on the way had its method
                    /// run.
                    NeedInput,
                    /// A positioned action's method ran and its value is
                    /// where its production will take it: the step stopped
                    /// there, and nothing else was made after it.
                    /// [`Input::Pending`] goes on from there, and the action
                    /// is not run again.
                    Output,
                    /// The input is accepted, at the end of it: the start
                    /// rule's value is [`Parser::take_root`]'s to take.
                    /// `advance` says so again, whatever it is given.
                    Finished,
                    /// A method refused, and the step stopped there, nothing
                    /// after it run; or the token at the position is
                    /// refused by the grammar. The parse stays at this error
                    /// until it is
                    /// [`reset`](Parser::reset): the error is
                    /// [`Parser::error`]'s to observe and
                    /// [`Parser::take_error`]'s to take.
                    Error,
                }

                #session

                /// The parse's status between steps: going, accepted, or
                /// refused for good.
                #[derive(Clone, Copy, PartialEq, Eq)]
                enum Status {
                    Going,
                    Finished,
                    Refused,
                }
                /// What a session that scans keeps besides the walk: the
                /// scanner, the chunk it is fed from, and how far.
                struct Scan<'i> {
                    source: self::lexed::Source<'i>,
                    /// The chunk scanned last, reused: emptied and filled
                    /// again by each call, its capacity kept.
                    chunk: self::lexed::Scanned,
                    /// How many of the chunk's tokens the walk has taken.
                    taken: usize,
                    /// The depth the scanner ended at, where it said the
                    /// input ended: the end is the walk's once the chunk
                    /// is fed, unless a mode left open is refused.
                    ended: ::core::option::Option<usize>,
                    #scan_paused
                    /// The last kind the scanner made, ignored or not: what
                    /// an end inside one mode is judged by.
                    last: ::core::option::Option<u8>,
                }

                impl<'i> Scan<'i> {
                    fn new(input: &'i Text) -> Scan<'i> {
                        Scan {
                            source: self::lexed::Source::new(input),
                            chunk: self::lexed::Scanned { spans: ::std::vec::Vec::new(), kinds: ::std::vec::Vec::new() },
                            taken: 0,
                            ended: ::core::option::Option::None,
                            #scan_paused_new
                            last: ::core::option::Option::None,
                        }
                    }

                    /// At the start of `input` again: the scanner's own
                    /// reset, the last input's chunk emptied with its
                    /// buffers kept, and the walk's place in it forgotten.
                    fn reset(&mut self, input: &'i Text) {
                        self.source.reset(input);
                        self.chunk.kinds.clear();
                        self.chunk.spans.clear();
                        self.taken = 0;
                        self.ended = ::core::option::Option::None;
                        #scan_paused_reset
                        self.last = ::core::option::Option::None;
                    }

                    #scan_next
                }

                #batch

                /// A reduction tape of this grammar, as `parse_kinds`
                /// writes it, run through the semantics: each production or
                /// positioned action's method once, in the tape's order. `spans` are the tokens
                /// the tape was parsed from and `input` the text they
                /// index.
                ///
                /// # Panics
                /// If the tape is not one `parse_kinds` returned `Ok` for
                /// over tokens of these spans, or if `spans` are not those
                /// this lexer produced for `input`.
                pub fn fold<'i, S>(
                    input: &'i Text,
                    spans: &[(u32, u32)],
                    tape: &[#runtime::tape::Reduction],
                    state: &mut S,
                ) -> ::core::result::Result<S::#start_ty, Error<S::Error>>
                where
                    S: Semantics<'i>,
                {
                    let mut b = Build::new(input, spans);
                    for red in tape {
                        b.reduce(red.rule, red.end, state)?;
                    }
                    ::core::result::Result::Ok(b.root())
                }

                /// The values while they are built: one stack per
                /// nonterminal, each value beside the offset it started
                /// at, since a completed production says only where it
                /// ended. The state is not among them.
                #[allow(dead_code)]
                struct Build<'i, 's, S: Semantics<'i>> {
                    input: &'i Text,
                    spans: Spans<'s>,
                    #depth_fields
                    #(#stack_fields)*
                }

                /// The tokens' spans, as a reduction finds a payload's
                /// text and a production's place by index: the caller's,
                /// where the tokens were given, or the session's own,
                /// grown as it scans. Only the tokens the walk is given
                /// are in them, so their indices are the walk's.
                enum Spans<'s> {
                    Given(&'s [(u32, u32)]),
                    Grown(::std::vec::Vec<(u32, u32)>),
                }

                impl<'s> Spans<'s> {
                    #[inline(always)]
                    fn of(&self) -> &[(u32, u32)] {
                        match self {
                            Spans::Given(spans) => spans,
                            Spans::Grown(spans) => spans,
                        }
                    }
                }

                #[allow(unused_variables, unused_mut, unused_assignments, dead_code, clippy::let_unit_value)]
                impl<'i, 's, S: Semantics<'i>> Build<'i, 's, S> {
                    fn new(input: &'i Text, spans: &'s [(u32, u32)]) -> Self {
                        Build {
                            input,
                            spans: Spans::Given(spans),
                            #depth_news
                            #(#stacks: ::std::vec::Vec::new(),)*
                        }
                    }

                    /// The tokens' spans the session's own, as a scanning
                    /// session's are: nothing outside holds them.
                    fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>) -> Self {
                        Build {
                            input,
                            spans: Spans::Grown(spans),
                            #depth_news
                            #(#stacks: ::std::vec::Vec::new(),)*
                        }
                    }

                    /// Over a resident input the session scans, the spans
                    /// its own, grown as the tokens are given.
                    fn scan(input: &'i Text) -> Self {
                        Build {
                            input,
                            spans: Spans::Grown(::std::vec::Vec::new()),
                            #depth_news
                            #(#stacks: ::std::vec::Vec::new(),)*
                        }
                    }

                    /// The stacks emptied, their room kept.
                    fn clear(&mut self) {
                        #depth_clear
                        #(self.#stacks.clear();)*
                    }

                    /// Back to the start of another input: the stacks
                    /// emptied, their room kept.
                    fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                        self.input = input;
                        self.spans = Spans::Given(spans);
                        self.clear();
                    }

                    /// Back to the start of another resident input to be
                    /// scanned: the stacks emptied and the spans' own
                    /// buffer kept where there is one, made where the
                    /// tokens were given before.
                    fn reset_scan(&mut self, input: &'i Text) {
                        self.input = input;
                        match &mut self.spans {
                            Spans::Grown(spans) => spans.clear(),
                            Spans::Given(_) => self.spans = Spans::Grown(::std::vec::Vec::new()),
                        }
                        self.clear();
                    }

                    /// A token given to the walk, its span kept for the
                    /// reductions over it.
                    fn push_span(&mut self, span: (u32, u32)) {
                        match &mut self.spans {
                            Spans::Grown(spans) => spans.push(span),
                            Spans::Given(_) => ::core::unreachable!("a session that scans keeps its own spans"),
                        }
                    }

                    /// The finished value, the start rule being complete.
                    fn root(&mut self) -> S::#start_ty {
                        self.#root_stack.pop().map(|(_, root)| root).expect("the root was taken")
                    }

                    /// One reduction: the production's method or the
                    /// sugar's constructor, its value pushed on its
                    /// nonterminal's stack; the method runs over `state`.
                    #[inline]
                    fn reduce(&mut self, rule: #runtime::lr::RuleId, end: u32, state: &mut S) -> ::core::result::Result<(), Error<S::Error>> {
                        match rule.0 {
                            #(#arms)*
                            _ => ::core::unreachable!("a reduction names this grammar's rules"),
                        }
                    }

                    #(#actions)*
                }

                /// Whether a reduction is a positioned action's, whose
                /// completion a [`Parser`] stops after.
                #[inline(always)]
                fn __parso_is_action(rule: #runtime::lr::RuleId) -> bool {
                    #is_action
                }

                #keep_seen

                /// A mode the input ended inside, as the whole scan
                /// refuses one: the error at `end`, or nothing where the
                /// input is whole. `open` is how many modes the scanner
                /// ended inside and `last` the kind of the token before
                /// the end, if any.
                fn __parso_open_refused<E>(
                    open: usize,
                    last: ::core::option::Option<u8>,
                    end: usize,
                ) -> ::core::option::Option<Error<E>> {
                    #open_refused
                }

                /// The grammar's parts as a refusal says them.
                struct __Names;

                impl #runtime::syntax::Names for __Names {
                    fn node(&self, nt: usize) -> ::std::borrow::Cow<'static, str> {
                        ::std::borrow::Cow::Borrowed(super::__PARSO_NODES[nt])
                    }
                    fn label(&self, rule: usize) -> ::core::option::Option<::std::borrow::Cow<'static, str>> {
                        let label = super::__PARSO_LABELS[rule];
                        (!label.is_empty()).then_some(::std::borrow::Cow::Borrowed(label))
                    }
                    fn start(&self) -> ::std::borrow::Cow<'static, str> {
                        ::std::borrow::Cow::Borrowed(super::__PARSO_START)
                    }
                    fn term(&self, col: usize) -> ::std::string::String {
                        super::describe_expected(&super::__PARSO_TERMS[col])
                    }
                    fn words(&self, rule: &str) -> ::core::option::Option<::std::borrow::Cow<'static, str>> {
                        super::describe_rule(rule).map(::std::borrow::Cow::Borrowed)
                    }
                }

                /// The LR tier's error over the tokens it was found in,
                /// said as the grammar's `parse` says one.
                fn __parso_syntax<E>(
                    input: &Text,
                    spans: &[(u32, u32)],
                    kinds: &[u8],
                    e: #runtime::lr::ParseError<char, &'static str>,
                ) -> Error<E> {
                    let (offset, found): (usize, ::core::option::Option<&Text>) = match spans.get(e.pos) {
                        ::core::option::Option::Some(&(from, to)) => {
                            (from as usize, ::core::option::Option::Some(&input[from as usize..to as usize]))
                        }
                        ::core::option::Option::None => (input.len(), ::core::option::Option::None),
                    };
                    #too_deep_said
                    let explained = super::__parso_explain(kinds, e.pos);
                    let start = |pos: usize| spans.get(pos).map_or(input.len(), |&(from, _)| from as usize);
                    Error::Syntax(#runtime::syntax::refusal(&explained, &__Names, start, offset, found))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ident;
    use quote::quote;

    /// A parser's expansion, or what its parse refused.
    fn parser(src: proc_macro2::TokenStream) -> String {
        crate::parser::parser_tokens(src).to_string()
    }

    /// A grammar's expansion, or what its parse refused.
    fn grammar(src: proc_macro2::TokenStream) -> String {
        syn::parse2::<crate::grammar::GrammarInput>(src).map_or_else(|e| e.to_string(), |g| match crate::grammar::expand_grammar(g, false, None) {
            Ok(out) => out.module.to_string(),
            Err(refused) => refused.out.to_string(),
        })
    }

    fn calc(directives: proc_macro2::TokenStream) -> String {
        parser(quote! {
            calc {
                ws = [' '];
                Num = ['0'..='9']+;
                start value;
                #directives
                rule value {
                    left { value "+" Num = "add" }
                    Num = "num",
                    "[" sep(value, ",") "]" = "list",
                    "(" [value] ")" = "opt",
                }
            }
        })
    }

    #[test]
    fn the_trait_has_a_type_a_rule_and_a_method_a_production() {
        let out = calc(quote! { semantics; });
        assert!(!out.contains("compile_error"), "{out}");
        for said in [
            "pub mod semantics",
            "pub use self :: grammar :: semantics ;",
            "pub trait Semantics < 'i >",
            "type Error ;",
            "type Value ;",
            "fn value_add (& mut self , span : Span , a0 : Self :: Value , a1 : & 'i Text)",
            "fn value_num (& mut self , span : Span , a0 : & 'i Text)",
            "fn value_list (& mut self , span : Span , a0 : :: std :: vec :: Vec < Self :: Value >)",
            "fn value_opt (& mut self , span : Span , a0 : :: core :: option :: Option < Self :: Value >)",
            "pub fn parse < 'i , S > (input : & 'i Text , state : & mut S)",
            "pub fn parse_tokens < 'i , S >",
            "pub fn parse_tokens_by_tape < 'i , S >",
            "pub fn fold < 'i , S >",
            "super :: parse_kinds (kinds , & mut tape)",
            "pub enum Error < E >",
        ] {
            assert!(out.contains(said), "{said} in {out}");
        }
        // Every method is a written production's: four, `$next` aside.
        assert_eq!(out.matches("fn value_").count(), 4, "{out}");
        // A `grammar!` with the tree and the semantics has both modules,
        // the semantics beside the tree, each its own.
        let out = grammar(quote! {
            g { tokens toks; start e; terminal '+' = Plus; ast; semantics; rule e { e '+' Id = "add", Id = "one", } }
        });
        assert!(out.contains("pub mod ast") && out.contains("pub mod semantics") && out.contains("pub use self :: ast :: parse ;"), "{out}");
    }

    #[test]
    fn a_positioned_action_consumes_the_prefix_and_its_output_replaces_it() {
        let out = parser(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                start value;
                semantics;
                rule value {
                    left { value "+" @head Num = "add" }
                    Num = "num",
                }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for said in [
            "type Head ;",
            "fn head (& mut self , span : Span , a0 : Self :: Value) -> :: core :: result :: Result < Self :: Head , Self :: Error >",
            "fn value_add (& mut self , span : Span , a0 : Self :: Head , a1 : & 'i Text)",
            "fn value_num (& mut self , span : Span , a0 : & 'i Text)",
        ] {
            assert!(out.contains(said), "{said} in {out}");
        }
    }

    #[test]
    fn a_session_is_emitted_and_the_batch_entry_points_run_it() {
        // Without actions, the batch's walk has nothing to pause at.
        let out = calc(quote! { semantics; });
        for said in [
            "pub use super :: Input ;",
            "pub enum Progress",
            "NeedInput ,",
            "Output ,",
            "Finished ,",
            "Error ,",
            "pub struct Parser < 'i , 's , S : Semantics < 'i >>",
            "lr : super :: Parser ,",
            "status : Status ,",
            "first : :: core :: option :: Option < Error < S :: Error >> ,",
            "pub fn new (input : & 'i Text , spans : & 's [(u32 , u32)]) -> Parser < 'i , 's , S >",
            "pub fn reset (& mut self , input : & 'i Text , spans : & 's [(u32 , u32)])",
            "pub fn advance (& mut self , input : Input , state : & mut S) -> Progress",
            "pub fn advance (& mut self , input : Input , state : & mut S) -> Progress",
            "Ok (()) if __parso_is_action (rule) => super :: Control :: Pause",
            "pub fn take_root (& mut self) -> S :: Value",
            "pub fn error (& self) -> :: core :: option :: Option < & Error < S :: Error >>",
            "pub fn take_error (& mut self) -> Error < S :: Error >",
            // The batch keeps its own walk, over the session's storage.
            "super :: __parso_reduce_kinds (kinds , & mut | rule , end | session . find (rule , end , state))",
            "fn find (& mut self , rule : ",
            ", end : u32 , state : & mut S)",
            ":: core :: option :: Option :: None => :: core :: result :: Result :: Ok (session . build . root ())",
            // The state is given to each reduction, not kept.
            "fn reduce (& mut self , rule : ",
            ", end : u32 , state : & mut S)",
            // The tier's `$next` makes nothing; the first production does.
            "fn r1 (& mut self , _end : u32 , _state : & mut S)",
            "fn r2 (& mut self , end : u32 , state : & mut S)",
        ] {
            assert!(out.contains(said), "{said} in {out}");
        }
        let (_, after) = out.split_once("fn __parso_is_action").expect("the actions' check");
        assert!(after.contains("let _ = rule ; false"), "{after}");
        // The fold is the tape's alone: no session in it.
        let fold = out.split_once("pub fn fold < 'i , S >").expect("the fold").1.split_once("struct Build").expect("the build").0;
        assert!(fold.contains("b . reduce (red . rule , red . end , state) ? ;") && !fold.contains("Parser"), "{fold}");

        // With a positioned action: the walk pauses after its rule, and
        // at the first finding, which is said at once.
        let out = parser(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                start value;
                semantics;
                rule value {
                    left { value "+" @head Num = "add" }
                    Num = "num",
                }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for said in [
            // The action's synthetic rule is the third: the tiers' aside.
            ":: core :: matches ! (rule . 0 , | 3u16)",
            ":: core :: result :: Result :: Err (e) => { * first = :: core :: option :: Option :: Some (e) ; super :: Control :: Pause }",
            "__parso_syntax (build . input , build . spans . of () , & lr . kinds , e)",
            "fn clear (& mut self) {",
        ] {
            assert!(out.contains(said), "{said} in {out}");
        }
    }

    /// A grammar one token decides: the session is a descent through the
    /// productions' frames, and the batch entry points beside it are the LR
    /// walk's, as the tape fold is.
    fn descent(src: proc_macro2::TokenStream) -> String {
        let out = parser(src);
        assert!(!out.contains("compile_error"), "{out}");
        let at = out.find("pub mod semantics").expect("the module");
        out[at..].to_string()
    }

    #[test]
    fn a_grammar_one_token_decides_gets_a_session_through_frames() {
        let out = descent(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                start list;
                semantics;
                rule atom { @make Num = "number" }
                rule list { @before atom @middle atom @after atom @last = "items" }
            }
        });
        // The frames: one a production open, and a stack of them the
        // session keeps; a closed production's value goes straight into
        // its parent's field, with no slot of its own.
        for said in [
            "enum FrameKind < 'i , S : Semantics < 'i >>",
            "v1 : :: core :: option :: Option < S :: Atom >",
            "struct Frame < 'i , S : Semantics < 'i >>",
            "frames : :: std :: vec :: Vec < Frame < 'i , S >>",
            "pub struct Parser < 'i , 's , S : Semantics < 'i >> { walk : Walk < 'i , 's , S >",
            "pub fn __parso_parse_tokens_frames < 'i , S >",
            "fn found (first : & mut :: core :: option :: Option < Error < S :: Error >>",
            "fn span_of (spans : & [(u32 , u32)]",
        ] {
            assert!(out.contains(said), "{said}");
        }
        // No LR walk drives the session, and no stack of values a nonterminal:
        // the per-nonterminal stacks are the fold's alone.
        assert!(!out.contains("lr : super :: Parser"), "{out}");
        let descent = out.split_once("enum FrameKind").expect("the frames").1.split_once("fn __parso_semantics_tokens").expect("the batch").0;
        assert!(!descent.contains("a child is reduced before its parent") && !descent.contains("push ((pos , v))"), "no value stacks in the session: {descent}");
        assert!(descent.contains("match * dot"), "the walk's turn: match *dot");
        // A production of one symbol closes as its symbol is taken, in the
        // shift's turn: the action's method is called with the stop after it.
        assert!(out.contains("if k != super :: __PARSO_DESCENT_KIND_0 { return Outcome :: Refused ; }"), "a terminal's shift in a frame's turn");
        assert!(out.contains("if pausing { return Outcome :: Output ; }"), "the action's stop");
        // An empty production is closed where it is chosen, on what may follow it there.
        assert!(out.matches("u32 :: MAX == u32 :: MAX").count() >= 2, "an empty production's span");
    }

    /// `output` names the commits: the session is written in regions, one
    /// a stop to the next; the productions open across a stop are
    /// continuations on the stack, the others inlined with their locals in
    /// the region's state, and the scanning session runs each chunk through
    /// the regions, keeping no pause.
    #[test]
    fn a_grammar_with_output_gets_a_session_through_regions() {
        let out = descent(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                start list;
                semantics;
                output before, last;
                rule atom { @make Num = "number" }
                rule list { @before atom @middle atom @after atom @last = "items" }
            }
        });
        for said in [
            "enum Cont < 'i , S : Semantics < 'i >>",
            "dot : u8 , start : u32 , v0 : :: core :: option :: Option < S :: Before >",
            "enum RState < 'i , S : Semantics < 'i >>",
            "E0 {",
            "fn region_0 (",
            "fn region_1 (",
            "pub fn owned_told (input : & 'i Text , spans : :: std :: vec :: Vec < (u32 , u32) > , told : fn (& mut S , u8 , u32))",
            "pub fn advance_kinds (& mut self , kinds : & [u8] , eof : bool , budget : u32 , state : & mut S) -> Progress",
            "pub fn committed (& mut self) -> :: std :: vec :: Drain < '_ , u32 >",
            "committed . push (* pos as u32) ;",
            "if pausing { committed . push (* pos as u32) ; * budget = (* budget) . saturating_sub (1) ; if * budget == 0 { return Outcome :: Output ; } }",
            "return Outcome :: Yield ;",
        ] {
            assert!(out.contains(said), "{said}");
        }
        // No frames, and no LR walk drives the session; the scanner's pause
        // and its token-at-a-time `next` are gone: a chunk is run through.
        assert!(out.contains("pub fn __parso_parse_tokens_frames < 'i , S >"), "the batch beside: {out}");
        assert!(!out.contains("FrameKind") && !out.contains("lr : super :: Parser"), "{out}");
        let session = out.split_once("pub struct Parser < 'i , 's , S : Semantics < 'i >> { walk : Walk").expect("the session").1.split_once("fn __parso_semantics_tokens").expect("the batch").0;
        assert!(!session.contains("paused") && !session.contains("fn next <"), "{session}");
        assert!(session.contains("next_chunk (& mut scan . chunk)"), "the chunk fetched by the scanning step: {session}");
        // The walk comes back to a continuation by its dot.
        assert!(out.contains("=> match * dot {"), "{out}");
    }

    /// A loop that recurses other than in its last position is no region's
    /// locals': the frames are written instead, the directive kept.
    #[test]
    fn a_loop_a_region_cannot_follow_keeps_the_frames() {
        let out = descent(quote! {
            p {
                ws = [' '];
                A = "a";
                B = "b";
                start e;
                semantics;
                output head;
                rule e { @head mid = "e" }
                rule mid { A mid B = "cons", = "nil" }
            }
        });
        assert!(out.contains("enum FrameKind") && out.contains("__parso_parse_tokens_frames"), "{out}");
        assert!(!out.contains("RState"), "{out}");
    }

    #[test]
    fn a_grammar_a_tier_decides_keeps_the_lr_session() {
        let out = descent(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                start value;
                semantics;
                rule value {
                    left { value "+" Num = "add" }
                    Num = "num",
                }
            }
        });
        assert!(out.contains("lr : super :: Parser ,"), "{out}");
        assert!(!out.contains("FrameKind") && !out.contains("__parso_parse_tokens_frames"), "{out}");
    }

    #[test]
    fn a_scanning_session_is_emitted_and_the_ignored_tokens_are_filtered() {
        // Without ignores, the whole scan is `structural`, and the end of
        // a scanned input the lexer's own word for a mode left open. The
        // semantics module alone is read: the lexer's and the tree's are
        // their own.
        let out = calc(quote! { semantics; });
        let out = &out[out.find("pub mod semantics").expect("the module")..];
        for said in [
            "pub type Source < 'i > = token :: TokenSource < 'i > ;",
            "pub type Scanned = token :: Structural ;",
            "scan : :: core :: option :: Option < Scan < 'i >> ,",
            "pub fn scan (input : & 'i Text) -> Parser < 'i , 's , S >",
            "scan : :: core :: option :: Option :: Some (Scan :: new (input)) ,",
            "pub fn reset_scan (& mut self , input : & 'i Text)",
            "pub fn advance_scan (& mut self , state : & mut S) -> Progress",
            "if :: core :: mem :: take (& mut scan . paused)",
            "fn next < S : Semantics < 'i >> (& mut self , store : & mut Build < 'i , '_ , S >)",
            "store . push_span (span) ;",
            "match __parso_open_refused (depth , self . last , store . input . len ())",
            "token :: Chunk :: End (depth)",
            "self . chunk . kinds . clear () ;",
            "enum Spans < 's >",
            "Given (& 's [(u32 , u32)]) ,",
            "Grown (:: std :: vec :: Vec < (u32 , u32) >) ,",
            "Spans :: Given (_) => :: core :: unreachable ! (\"a session that scans keeps its own spans\")",
            "spans : Spans :: Given (spans) ,",
            "spans : Spans :: Grown (:: std :: vec :: Vec :: new ()) ,",
            "(open > 0) . then (|| {",
            "ModedLexError :: Unclosed { depth : open }",
        ] {
            assert!(out.contains(said), "{said} in {out}");
        }
        assert!(out.contains("token :: structural (input)") && !out.contains("token :: structural_open (input)"), "{out}");
        assert!(!out.contains("__parso_keep_seen"), "nothing to filter: {out}");

        // With ignores: the tokens no rule sees are filtered out of the
        // whole scan and out of each chunk, and the end inside one mode
        // is whole where the token before it is one of them.
        let out = parser(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                comment "#";
                start value;
                semantics;
                rule value { left { value "+" Num = "add" } Num = "num", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        let out = &out[out.find("pub mod semantics").expect("the module")..];
        for said in [
            "token :: structural_open (input)",
            "__parso_open_refused (open , scan . kinds . last () . copied () , input . len ())",
            "__parso_keep_seen (& mut scan) ;",
            "fn __parso_keep_seen (scan : & mut self :: lexed :: Scanned)",
            "__parso_keep_seen (& mut self . chunk) ;",
            "(open > 1 || (open == 1 && ! last . is_some_and (ignored)))",
            ":: std :: string :: String :: from (\"1 mode\")",
            "Error :: unclosed (",
            "token :: Chunk :: More",
        ] {
            assert!(out.contains(said), "{said} in {out}");
        }
        assert!(!out.contains("token :: structural (input)") && !out.contains("ModedLexError :: Unclosed"), "{out}");
        // The filter's and the rule's closures are made where the path to
        // the tokens resolves, and used beside the grammar's own `Error`.
        assert_eq!(out.matches("| kind : u8 | kind == token :: K_Comment").count(), 2, "{out}");
        assert!(!out.contains("use super :: super :: * ; let ignored"), "the glob import is kept to a block of its own: {out}");
    }

    #[test]
    fn an_action_in_a_group_alternative_has_the_group_s_shape() {
        let out = parser(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                Id = ['a'..='z']+;
                start value;
                semantics;
                rule value { op:( Num @done | Id ) = "node" }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for said in [
            "type Value ;",
            "type ValueOp ;",
            "type Done ;",
            "fn done (& mut self , span : Span , a0 : & 'i Text)",
            "fn value_op_alt0 (& mut self , span : Span , a0 : Self :: Done)",
            "fn value_op_alt1 (& mut self , span : Span , a0 : & 'i Text)",
            "fn value_node (& mut self , span : Span , a0 : Self :: ValueOp)",
        ] {
            assert!(out.contains(said), "{said} in {out}");
        }
    }

    #[test]
    fn keyword_shaped_rules_and_actions_use_raw_identifiers() {
        let out = parser(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                start r#match;
                semantics;
                rule r#match { Num @r#fn "+" Num = "add", Num = "num", }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for said in ["type Match ;", "type Fn ;", "fn match_num", "fn r#fn", "fn match_add", "The output of action `r#fn`."] {
            assert!(out.contains(said), "{said} in {out}");
        }
        for name in ["self", "Self", "super", "crate"] {
            let error = ident(name, proc_macro2::Span::call_site()).err().expect("Rust cannot write this raw");
            assert!(error.to_string().contains("can't name a rule, group or action"), "{name}: {error}");
        }
    }

    #[test]
    fn positioned_action_mistakes_are_refused_and_the_marker_prints() {
        for (out, want) in [
            (
                parser(quote! { p { ws = [' ']; Id = ['a'..='z']+; start s; rule s { @head Id = "x", } } }),
                "`@name` is a semantic action: say `semantics;`",
            ),
            (
                parser(quote! { p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { [@head Id] = "x", } } }),
                "an action stands directly in a production or group alternative, not inside a list, option or repetition",
            ),
            (
                parser(quote! { p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { name:@head Id = "x", } } }),
                "an action is already named by `@head` and cannot be a field",
            ),
            (
                parser(quote! { p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { @head Id @head = "x", } } }),
                "`@head` names two actions of one production",
            ),
            (
                parser(quote! { p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { @head head = "x", } rule head { Id = "h", } } }),
                "would both be the type `Head`",
            ),
            (
                parser(quote! {
                    p { ws = [' ']; Num = ['0'..='9']+; Id = ['a'..='z']+; start value; semantics; rule value { @value_num Num = "first", Id = "num", } }
                }),
                "would both be the method `value_num`",
            ),
            (
                parser(quote! { p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { @error Id = "x", } } }),
                "would be the type `Error`, which is the trait's own",
            ),
        ] {
            assert!(out.contains("compile_error") && out.contains(want), "{want}: {out}");
        }
        let read = parso_dsl::text::parser(
            "p { ws = [' ']; Num = ['0'..='9']+; start value; semantics; rule value { left { value \"+\" @head Num = \"add\" } Num = \"num\", } }",
        )
        .unwrap();
        let printed = parso_dsl::print::parser(&read);
        assert!(printed.contains("value \"+\" @head Num"), "{printed}");
        assert_eq!(parso_dsl::text::parser(&printed).unwrap(), read);
    }

    #[test]
    fn synthetic_labels_are_reserved_and_common_prefix_actions_conflict() {
        for label in ["$next", "$action"] {
            let out = parser(quote! {
                p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { Id = #label, } }
            });
            assert!(out.contains("compile_error") && out.contains("is reserved for a production the grammar makes"), "{label}: {out}");
        }
        let out = parser(quote! {
            p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { Id @left = "left", Id @right = "right", } }
        });
        assert!(out.contains("compile_error") && out.contains("one token of lookahead does not decide"), "{out}");
        assert!(out.contains("end `@left → Id`") && out.contains("end `@right → Id`"), "{out}");
    }

    #[test]
    fn names_are_snake_and_types_camel_and_collide() {
        // A rule's only production is the rule alone; a group is named by
        // its field; `Option` is `()` where nothing is kept.
        let out = parser(quote! {
            p {
                ws = [' '];
                Id = ['a'..='z']+;
                Num = ['0'..='9']+;
                start expr;
                semantics;
                rule expr { op:( Num | Id ) = "bin", }
            }
        });
        for said in ["fn expr_bin (& mut self , span : Span , a0 : Self :: ExprOp)", "type ExprOp ;", "fn expr_op_alt0", "fn expr_op_alt1"] {
            assert!(out.contains(said), "{said} in {out}");
        }
        // Collisions, at the label's span: two methods of one name (a
        // rule's own, and a rule's with a label's), two types of one
        // name, and the trait's own `Error`.
        let out = parser(quote! {
            p {
                ws = [' '];
                Id = ['a'..='z']+;
                start s;
                semantics;
                rule s { a_b "+" a = "s", }
                rule a_b { Id = "c", }
                rule a { Id = "b_c", }
            }
        });
        assert!(
            out.contains("rule `a`'s production `b_c` and rule `a_b`'s production `c` would both be the method `a_b_c`"),
            "{out}"
        );
        // A `parser!` has the tree always, which refuses this first; a
        // `grammar!` with the semantics alone says it here.
        let out = grammar(quote! {
            g { tokens toks; start a_b; terminal '+' = Plus; semantics; rule a_b { aB '+' = "x", } rule aB { Id = "y", } }
        });
        assert!(out.contains("rule `aB` and rule `a_b` would both be the type `AB`"), "{out}");
        let out = parser(quote! {
            p {
                ws = [' '];
                Id = ['a'..='z']+;
                start s;
                semantics;
                rule s { error = "x", }
                rule error { Id = "y", }
            }
        });
        assert!(out.contains("rule `error` would be the type `Error`, which is the trait's own"), "{out}");
    }

    #[test]
    fn what_is_refused_is_said() {
        let out = parser(quote! {
            p {
                ws = [' '];
                Id = ['a'..='z']+;
                start s;
                semantics;
                semantics;
                rule s { Id = "x", }
            }
        });
        assert!(out.contains("`semantics` is declared twice"), "{out}");
        // Without the direct LR tier, there is no tape to fold: said as
        // `ast` is.
        let out = grammar(quote! { g { start s; semantics; rule s { Id = "id", } } });
        assert!(out.contains("`semantics` folds the tape of the direct LR tier"), "{out}");
        let out = grammar(quote! { g { tokens toks; start s; terminal '(' = Open; semantics; rule s { '(' sep(Id, Op) = "list", } } });
        assert!(out.contains("has a separator that carries text or a rule"), "{out}");
        // A parser's description keeps the directive through printing.
        let read = parso_dsl::text::parser("p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { Id = \"x\", } }").unwrap();
        assert!(read.grammar.semantics.is_some());
        let printed = parso_dsl::print::parser(&read);
        assert!(printed.contains("semantics;\n"), "{printed}");
        assert!(parso_dsl::print::grammar(&read.grammar).contains("semantics;\n"));
    }
}
