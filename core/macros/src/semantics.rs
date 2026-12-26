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
//! Where one token decides every production, the module builds a verified
//! [`parso_core::walk_ir::WalkIr`] and emits a single unified backend
//! ([`walk`]): a direct batch engine (`__parso_walk_batch`) and a resumable
//! pull session (`Parser`) backed by the same IR, using O(1) tail-loops for
//! `silent` and list rules, collect-and-unwind loops for tail-recursive
//! rules, and typed continuation frames with linear single-entry fusion for
//! cyclic components. The LR walk and tape fold remain the reference for
//! non-predictive and tiered grammars.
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
use parso_core::lr::{ExpectedTerm, Term};
use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};

use crate::ast::{surface_syms, NameSpans};
use crate::descent::{MacroLr, MacroPlan};
use parso_core::walk_ir::{NtKind, SccKind, WalkIr};
use parso_dsl::grammar::{Made, NEXT_TIER};

mod walk;

/// What a nonterminal is, as the lowering says it ([`Made`]), a group's
/// number aside.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Class {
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
pub(super) enum Via {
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
pub(super) fn ident(name: &str, span: Span) -> syn::Result<Ident> {
    let raw = name.strip_prefix("r#").unwrap_or(name);
    if raw.is_empty() || matches!(raw, "self" | "Self" | "super" | "crate" | "_") {
        return Err(syn::Error::new(span, format!("`semantics`: `{name}` can't name a rule, group or action")));
    }
    if let Ok(id) = syn::parse_str::<Ident>(raw) {
        return Ok(id);
    }
    if syn::parse_str::<Ident>(&format!("r#{raw}")).is_ok() {
        return Ok(Ident::new_raw(raw, span));
    }
    Err(syn::Error::new(span, format!("`semantics`: `{name}` is not a valid Rust identifier")))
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
pub(super) struct Model<'a, 'g> {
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

/// `pub mod semantics`, or why this grammar can't have one. Given the LR
/// tables, builds a verified [`WalkIr`] and emits the unified batch + pull
/// backend ([`walk`]) whenever the start SCC is predictive (delegating any
/// non-LL(1) or tiered child SCCs to embedded [`ParseIr`](parso_core::ir_walk::ParseIr)
/// subwalks); otherwise keeps the LR walk. Returns `(tokens, used_walk)`.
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
    is_bytes: bool,
) -> Result<(TokenStream2, bool), syn::Error> {
    let mut model = Model::of(plan, start, spans, silents)?;
    let (types, methods) = model.trait_items()?;
    let fold = model.fold_actions(nesting, runtime)?;
    model.check_output(output)?;
    let walk_out = match lr {
        Some(lr) => {
            let nt_kinds: Vec<NtKind> = (0..model.n)
                .map(|a| match model.class[a] {
                    Class::Rule | Class::Group => NtKind::Rule,
                    Class::Action => NtKind::Action,
                    Class::Opt => NtKind::Opt,
                    Class::Rep | Class::Sep | Class::Tail | Class::Trail => NtKind::List,
                    Class::Silent => NtKind::Silent,
                    Class::Tier => NtKind::Tier,
                })
                .collect();
            let commits: Vec<bool> = (0..plan.rules())
                .map(|r| r > 0 && model.is_commit(r as u32))
                .collect();
            match WalkIr::build(plan, lr, &nt_kinds, Some(&commits)) {
                Some(ir) if ir.nts[ir.start as usize].scc_kind != SccKind::LrSubwalk => {
                    Some(walk::emit(&model, &ir, runtime, tokens, ignored, nesting, is_bytes)?)
                }
                _ => None,
            }
        }
        None => None,
    };
    let used_walk = walk_out.is_some();
    Ok((model.entry_points(runtime, tokens, ignored, nesting, &types, &methods, &fold, walk_out.as_ref(), is_bytes), used_walk))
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

    pub(super) fn tuple(parts: Vec<TokenStream2>) -> TokenStream2 {
        match parts.len() {
            0 => quote! { () },
            1 => parts.into_iter().next().expect("one"),
            _ => quote! { (#(#parts),*) },
        }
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
                    let ::core::option::Option::Some(deep) = deep.checked_add(#bump) else {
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

    /// The module and its entry points: the trait, the error, `parse`,
    /// `parse_tokens`, `parse_tokens_by_tape` and `fold`, and the
    /// `Build` the fold runs, which is the storage of `Parser`, the same
    /// parse as a session — or, where one token decides every
    /// production, the structured `WalkIr` descent.
    fn entry_points(
        &self,
        runtime: &TokenStream2,
        tokens: &syn::Path,
        ignored: &[Ident],
        nesting: Option<u32>,
        types: &[TokenStream2],
        methods: &[TokenStream2],
        fold: &FoldOut,
        walk_out: Option<&walk::WalkOut>,
        is_bytes: bool,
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
        // The session and the batch: the LR walk's, or the unified WalkIr's.
        let (store_ty, session, batch) = match walk_out {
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
                    #[inline]
                    pub fn position(&self) -> usize {
                        self.lr.position()
                    }

                    /// The span of the token at `pos`, as the session holds
                    /// it: its start and end in the input, [`new`](Parser::new)'s
                    /// as the caller gave them and [`owned`](Parser::owned)'s
                    /// as the session keeps them. `None` past the last.
                    #[inline]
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
            ::core::option::Option::Some(walk::WalkOut { session_items, batch_fn, .. }) => (
                quote! { Walk },
                quote! { #session_items },
                quote! { #batch_fn },
            ),
        };
        // A scanning session that stops for a token feeds the walk one
        // token a time and pauses the scanner at a stop; the WalkIr session
        // is fed each chunk's tokens whole and never pauses.
        let (scan_paused, scan_paused_new, scan_paused_reset, scan_next) = match walk_out {
            ::core::option::Option::Some(_) => (TokenStream2::new(), TokenStream2::new(), TokenStream2::new(), TokenStream2::new()),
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

        let parse_body = if is_bytes && walk_out.is_some_and(|w| w.has_cursor_walk) {
            quote! {
                let mut __ahead = {
                    #[allow(unused_imports)]
                    use super::super::*;
                    #tokens::ahead(input)
                };
                match __parso_walk_cursor(&mut __ahead, state) {
                    ::core::result::Result::Ok(root) => ::core::result::Result::Ok(root),
                    ::core::result::Result::Err(__CursorErr::Syntax(why)) => {
                        #scan
                        match super::__parso_reduce_kinds(&scan.kinds, &mut |_, _| {}) {
                            ::core::result::Result::Err(se) => ::core::result::Result::Err(__parso_syntax(input, &scan.spans, &scan.kinds, se)),
                            ::core::result::Result::Ok(()) => ::core::result::Result::Err(__parso_cursor_syntax(&__ahead, why)),
                        }
                    }
                    ::core::result::Result::Err(__CursorErr::Finding(e)) => {
                        #scan
                        if let ::core::result::Result::Err(se) = super::__parso_reduce_kinds(&scan.kinds, &mut |_, _| {}) {
                            return ::core::result::Result::Err(__parso_syntax(input, &scan.spans, &scan.kinds, se));
                        }
                        ::core::result::Result::Err(e)
                    }
                }
            }
        } else {
            quote! {
                #scan
                __parso_semantics_tokens(input, &scan.spans, &scan.kinds, state)
            }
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
                #[derive(::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq)]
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
                    #parse_body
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
                #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq)]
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
                #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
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
                    #[inline]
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
                #[inline]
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
                #[cold]
                #[inline(never)]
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

    /// A grammar one token decides: the structured `WalkIr` descent serves
    /// both the batch entry points and the session, while the tape fold stays
    /// on the LR walk.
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
        for said in [
            "enum SessFrame < 'i , S : Semantics < 'i >>",
            "enum SessVal < 'i , S : Semantics < 'i >>",
            "frames : :: std :: vec :: Vec < SessFrame < 'i , S >>",
            "pub struct Parser < 'i , 's , S : Semantics < 'i >> { walk : Walk < 'i , 's , S >",
            "fn __parso_walk_batch < 'i , S : Semantics < 'i >>",
            "pub fn __parso_parse_tokens_lr < 'i , S >",
            "fn __parso_walk_span_of (spans : & [(u32 , u32)]",
        ] {
            assert!(out.contains(said), "{said}");
        }
        assert!(!out.contains("lr : super :: Parser"), "{out}");
    }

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
            "enum SessFrame < 'i , S : Semantics < 'i >>",
            "fn __parso_walk_batch < 'i , S : Semantics < 'i >>",
            "pub fn owned_told (input : & 'i Text , spans : :: std :: vec :: Vec < (u32 , u32) > , told : fn (& mut S , u8 , u32))",
            "pub fn advance_kinds (& mut self , kinds : & [u8] , eof : bool , budget : u32 , state : & mut S) -> Progress",
            "pub fn committed (& mut self) -> :: std :: vec :: Drain < '_ , u32 >",
            "committed . push (__pos as u32) ;",
            "__budget -= 1 ;",
        ] {
            assert!(out.contains(said), "{said}");
        }
        assert!(out.contains("pub fn __parso_parse_tokens_lr < 'i , S >"), "{out}");
        assert!(!out.contains("lr : super :: Parser"), "{out}");
        let session = out.split_once("pub struct Parser < 'i , 's , S : Semantics < 'i >> { walk : Walk").expect("the session").1.split_once("fn __parso_semantics_tokens").expect("the batch").0;
        assert!(!session.contains("paused") && !session.contains("fn next <"), "{session}");
        assert!(session.contains("next_chunk (& mut __parso_scan . chunk)"), "{session}");
    }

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
        assert!(out.contains("enum SessFrame") && out.contains("fn __parso_walk_batch"), "{out}");
        assert!(!out.contains("lr : super :: Parser"), "{out}");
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
        assert!(!out.contains("SessFrame") && !out.contains("__parso_walk_batch"), "{out}");
    }

    #[test]
    fn a_hybrid_grammar_with_tiered_subrule_emits_walk_and_subwalk() {
        let out = descent(quote! {
            p {
                ws = [' '];
                Num = ['0'..='9']+;
                start prog;
                semantics;
                rule prog { "let" expr ";" = "stmt" }
                rule expr {
                    left { expr "+" Num = "add" }
                    Num = "num",
                }
            }
        });
        assert!(out.contains("__parso_walk_batch"), "{out}");
        assert!(out.contains("__PARSO_SUBWALK_0"), "{out}");
        assert!(out.contains("SW0"), "{out}");
        assert!(!out.contains("lr : super :: Parser ,"), "{out}");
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
                parser(quote! { p { ws = [' ']; Id = ['a'..='z']+; start s; semantics; rule s { sep(Id, @x ",") = "x", } } }),
                "an action cannot stand in a `sep` separator, which carries no value; place it in the item instead",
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

    #[test]
    fn byte_parser_with_semantics_emits_cursor_and_one_entry_points() {
        let out = parser(quote! {
            pub bytes b {
                Nil = 0xC0;
                Num = 0xCC any;
                Arr = [0x90..=0x9F] items(tag & 0x0F);
                Map = [0x80..=0x8F] items(2 * (tag & 0x0F));
                end End;
                start value;
                semantics;
                rule value {
                    Nil = "nil",
                    Num = "num",
                    Arr value* End = "array",
                    Map pair* End = "map",
                }
                rule pair {
                    value value = "pair",
                }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        for said in [
            "pub fn parse_cursor <",
            "pub fn parse_one <",
            "fn __parso_walk_cursor <",
            "pub enum Chunk",
            "pub struct TokenSource",
            "ListCont_",
            "list_capacity",
            "__acc . push",
        ] {
            assert!(out.contains(said), "missing `{said}` in:\n{out}");
        }
    }

    #[test]
    fn cyclic_sep_batch_and_cursor_avoid_insert_zero() {
        let out = parser(quote! {
            pub sep_json {
                ws = [' '];
                Num = ['0'..='9']+;
                start value;
                semantics;
                rule value {
                    Num = "num",
                    "[" sep(value, ",") "]" = "arr",
                }
            }
        });
        assert!(!out.contains("compile_error"), "{out}");
        let batch_start = out.find("fn __parso_walk_batch").expect("batch fn");
        let rest = &out[batch_start..];
        let batch_end = rest.find("pub fn parse_tokens").unwrap_or(rest.len());
        let batch_and_cursor = &rest[..batch_end];
        assert!(
            !batch_and_cursor.contains("insert (0") && !batch_and_cursor.contains("insert(0"),
            "batch/cursor must not call Vec::insert(0, ...) for cyclic sep:\n{batch_and_cursor}"
        );
        // Also check parse_cursor / __parso_walk_cursor_inner.
        let cur_start = out.find("fn __parso_walk_cursor_inner").expect("cursor fn");
        let cur_code = &out[cur_start..];
        assert!(
            !cur_code.contains("insert (0") && !cur_code.contains("insert(0"),
            "cursor walk must not call Vec::insert(0, ...) for cyclic sep:\n{cur_code}"
        );
    }

    #[test]
    fn parse_one_emits_for_lazy_start_and_omits_for_right_edge_list() {
        let lazy_start = parser(quote! {
            pub lazy_one {
                ws = [' '];
                Num = ['0'..='9']+;
                start pair;
                semantics;
                rule pair {
                    "(" Num ")" = "p",
                }
            }
        });
        assert!(!lazy_start.contains("compile_error"), "{lazy_start}");
        assert!(lazy_start.contains("pub fn parse_one <"), "{lazy_start}");

        let right_list = parser(quote! {
            pub rlist {
                ws = [' '];
                Num = ['0'..='9']+;
                start doc;
                semantics;
                rule doc {
                    Num ("+" Num)* = "d",
                }
            }
        });
        assert!(!right_list.contains("compile_error"), "{right_list}");
        assert!(!right_list.contains("pub fn parse_one <"), "right-edge list must not emit parse_one:\n{right_list}");
    }

    #[test]
    fn invalid_dsl_idents_and_ast_reserved_root_error_without_panic() {
        let sp = proc_macro2::Span::call_site();
        assert!(ident(&super::snake("__"), sp).is_err());
        assert!(ident(&super::snake("_1"), sp).is_err());
        assert!(ident("r#self", sp).is_err());
        assert!(ident("r#super", sp).is_err());
        assert!(ident("r#crate", sp).is_err());
        assert!(ident("r#Self", sp).is_err());
        assert!(ident("r#_", sp).is_err());
        assert!(ident("r#type", sp).is_ok());

        let out = parser(quote! {
            pub bad_ast {
                ws = [' '];
                Num = ['0'..='9']+;
                start root;
                ast;
                rule root {
                    Num = "num",
                }
            }
        });
        assert!(out.contains("compile_error") && out.contains("reserved by `ast`"), "{out}");
    }
}
