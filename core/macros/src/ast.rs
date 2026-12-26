//! The typed tree: what `ast;` in `grammar!` emits. An enum per rule
//! with a variant per production, built by the LR tier's reductions or
//! folded from their tape, so any grammar the LR tier takes gets a tree in
//! its own types and nobody writes the walk from `Tree` to them.
//!
//! What a symbol becomes: an exact terminal nothing, a payload terminal
//! its text, a rule that rule's enum. Sugar reads as what it means: `x?`
//! an `Option`, `x*`, `x+` and `sep(x, s)` a `Vec`, a group an enum of
//! its alternatives. A rule that holds itself by value is boxed there
//! and nowhere else; inside a `Vec` nothing is.

use std::collections::{BTreeMap, BTreeSet};

use parso_core::gplan::PlanSym;
use parso_core::lr::{ExpectedTerm, Term};
use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};

use crate::descent::MacroPlan;
use parso_dsl::grammar::{Lowered, Made, ACTION, NEXT_TIER};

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
    /// `sep_trailing(x, s)`, `sep1_trailing(x, s)`: items with a
    /// separator between them and one after the last if it likes,
    /// `empty`, `one: x`, `last: x s`, `more: x s self`.
    Trail,
    /// The synthetic production of a positioned semantic action. It is
    /// transparent to the tree: the enclosing production consumes the
    /// action's output, while the tree reads the action's prefix.
    Action,
    /// A tier of a rule that has them: no type of its own, its
    /// productions being the rule's.
    Tier,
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

/// The symbols a production had before its actions were made synthetic
/// nonterminals. Each action expands to the prefix it consumed, including
/// any earlier action's output in the same position.
pub(super) fn surface_syms(plan: &MacroPlan<'_>, lowered: &Lowered, r: u32) -> Vec<PlanSym> {
    fn walk(plan: &MacroPlan<'_>, lowered: &Lowered, sym: PlanSym, out: &mut Vec<PlanSym>) {
        if let PlanSym::Nt(b) = sym {
            let name = plan.nonterminals()[b as usize];
            if lowered.sugar.iter().any(|s| s.nt == name && s.made == Made::Action) {
                let action = (1..plan.rules() as u32)
                    .find(|&r| plan.rule_lhs(r) == b && plan.rule_prod(r).is_some_and(|p| *p == ACTION))
                    .expect("an action nonterminal has its synthetic production");
                for sym in plan.rule_syms(action) {
                    walk(plan, lowered, sym, out);
                }
                return;
            }
        }
        out.push(sym);
    }
    let mut out = Vec::new();
    for sym in plan.rule_syms(r) {
        walk(plan, lowered, sym, &mut out);
    }
    out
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

struct Cx<'a, 'g> {
    plan: &'a MacroPlan<'g>,
    class: Vec<Class>,
    /// A tier's rule, and for every other nonterminal itself: whose
    /// value a nonterminal's is.
    canon: Vec<u32>,
    /// The rules of each nonterminal, in the grammar's order.
    rules_of: Vec<Vec<u32>>,
    /// For what sugar lowered to: the nonterminal that refers to it.
    parent: Vec<Option<u32>>,
    /// The enums a `Rule` or `Group` holds by value, through options.
    inline: Vec<BTreeSet<u32>>,
    /// `(holder, inner)`: where a box goes. Enums that hold each other
    /// by value in a ring need one box in the ring and no more, so these
    /// are the edges that close a ring when the enums are walked depth
    /// first from the start rule: an enum holding one that is still being
    /// walked.
    boxed: BTreeSet<(u32, u32)>,
    /// Whether the nonterminal's type borrows from the input.
    borrows: Vec<bool>,
    names: Vec<String>,
    /// Where the DSL names each rule and each label: a type and a variant
    /// carry that span, so an editor goes from `Atom::Paren` to the rule
    /// and to the production.
    spans: &'a NameSpans<'a>,
    /// `ast spans;`, as `parser!` always says: a rule's type is a struct
    /// of its span and its `kind`, the enum of its productions, each
    /// generic over what it keeps of the span, `sparam`.
    spanned: bool,
    /// The span's type parameter: `S`, unless a rule's type is `S`.
    sparam: Ident,
}

/// Where a `grammar!` writes its rules' names and its productions' labels.
pub(super) struct NameSpans<'a> {
    pub rules: &'a [(String, proc_macro2::Span)],
    pub labels: &'a [(String, proc_macro2::Span)],
    /// Each positioned action's synthetic nonterminal and where `@name`
    /// is written.
    pub actions: &'a [(String, proc_macro2::Span)],
    /// The grammar lowered: what each nonterminal is and of which rule
    /// (`Lowered::origin`), and what the symbols of each production that
    /// names them are named (`Lowered::fields`).
    pub lowered: &'a Lowered,
}

/// A field's name as Rust has it: a keyword raw, `r#in`.
fn field_ident(name: &str) -> Result<Ident, String> {
    let raw = name.strip_prefix("r#").unwrap_or(name);
    if raw.is_empty() || matches!(raw, "self" | "Self" | "super" | "crate" | "_") {
        return Err(format!("`ast`: `{name}` can't name a field"));
    }
    if let Ok(id) = syn::parse_str::<Ident>(raw) {
        return Ok(id);
    }
    if syn::parse_str::<Ident>(&format!("r#{raw}")).is_ok() {
        return Ok(Ident::new_raw(raw, proc_macro2::Span::call_site()));
    }
    Err(format!("`ast`: `{name}` is not a valid Rust identifier"))
}

fn spanned(name: &str, at: Option<&(String, proc_macro2::Span)>) -> Ident {
    Ident::new(name, at.map_or_else(proc_macro2::Span::call_site, |(_, span)| *span))
}

/// Where a symbol's type is being written: inside an enum, where holding
/// that enum again needs a box, or inside a `Vec`, where nothing does.
#[derive(Clone, Copy)]
enum Place {
    In(u32),
    Heap,
}

impl Cx<'_, '_> {
    /// A production's symbols, a tier named by its rule.
    fn syms(&self, r: u32) -> Vec<PlanSym> {
        let mut syms = surface_syms(self.plan, self.spans.lowered, r);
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

    /// The production of `a` with this label. Rule numbers follow how
    /// names sort, so position within a nonterminal says nothing.
    fn rule_named(&self, a: u32, label: &str) -> u32 {
        *self.rules_of[a as usize]
            .iter()
            .find(|&&r| self.plan.rule_prod(r).is_some_and(|p| *p == label))
            .expect("the lowering made this production")
    }

    fn is_enum(&self, a: u32) -> bool {
        matches!(self.class[a as usize], Class::Rule | Class::Group)
    }

    /// The item of a list: the symbols of one element, without the
    /// nonterminal that continues it or the separator before it.
    fn list_item(&self, a: u32) -> Vec<PlanSym> {
        match self.class[a as usize] {
            // `more: body rep`
            Class::Rep => {
                let mut syms = self.syms(self.rule_named(a, "more"));
                syms.pop();
                syms
            }
            // `one: x`
            Class::Trail => self.syms(self.rule_named(a, "one")),
            // `some: item tail`
            Class::Sep => {
                let mut syms = self.syms(self.rule_named(a, "some"));
                syms.pop();
                syms
            }
            // `more: sep item tail`, the item being as long as the list's
            Class::Tail => {
                let list = self.parent[a as usize].expect("a tail belongs to a list");
                let n = self.list_item(list).len();
                let mut syms = self.syms(self.rule_named(a, "more"));
                syms.pop();
                syms.split_off(syms.len() - n)
            }
            _ => unreachable!("not a list"),
        }
    }

    /// For a list whose item is one enum and nothing else: that enum. Its
    /// items are then already side by side on the enum's own stack when
    /// the list's reductions fire, since a list is reduced after the last
    /// of them, so the fold counts them and takes the lot as one slice.
    /// Any other list is pushed item by item and turned round.
    fn drains(&self, a: u32) -> Option<u32> {
        if !matches!(self.class[a as usize], Class::Rep | Class::Sep | Class::Tail | Class::Trail) {
            return None;
        }
        match self.list_item(a)[..] {
            [PlanSym::Nt(b)] if self.is_enum(b) => Some(b),
            _ => None,
        }
    }

    /// What the fold keeps on a list's stack: a count where it counts,
    /// the list itself otherwise.
    fn counted(&self, a: u32) -> bool {
        matches!(self.class[a as usize], Class::Rep | Class::Sep | Class::Tail | Class::Trail)
            && (!self.any_carrier(&self.list_item(a)) || self.drains(a).is_some())
    }

    fn carries(&self, sym: &PlanSym) -> bool {
        match *sym {
            PlanSym::Nt(_) => true,
            PlanSym::Term(col) => matches!(self.plan.term(col), ExpectedTerm::Term(Term::Payload(_))),
        }
    }

    /// Whether a sequence has anything to keep. An option or a repetition
    /// of exact terminals alone is a flag or a count.
    fn any_carrier(&self, syms: &[PlanSym]) -> bool {
        syms.iter().any(|s| self.carries(s))
    }

    /// Where the symbols of `a`'s own productions are written.
    fn place_in(&self, a: u32) -> Place {
        match self.class[a as usize] {
            Class::Rule | Class::Group => Place::In(a),
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => Place::Heap,
            Class::Opt => self.place_in(self.parent[a as usize].expect("an option has a parent")),
            Class::Action => unreachable!("an action has no place in the tree"),
            Class::Tier => unreachable!("a tier is named by its rule"),
        }
    }

    fn enum_ident(&self, a: u32) -> Ident {
        let rule = self.plan.nonterminals()[a as usize].to_string();
        spanned(&self.names[a as usize], self.spans.rules.iter().find(|(r, _)| *r == rule))
    }

    /// The variant of a production, by its label.
    fn variant(&self, label: &str) -> Ident {
        spanned(&camel(label), self.spans.labels.iter().find(|(l, _)| l == label))
    }

    fn enum_ty(&self, a: u32) -> TokenStream2 {
        let id = self.enum_ident(a);
        let params = self.params(self.borrows[a as usize], self.spanned, false);
        quote! { #id #params }
    }

    /// `<'i, S>`, `<'i>`, `<S>` or nothing; with `default`, `S = Span`.
    fn params(&self, life: bool, span: bool, default: bool) -> TokenStream2 {
        let s = &self.sparam;
        let span = match (span, default) {
            (false, _) => None,
            (true, false) => Some(quote! { #s }),
            (true, true) => Some(quote! { #s = Span }),
        };
        match (life, span) {
            (true, Some(span)) => quote! { <'i, #span> },
            (true, None) => quote! { <'i> },
            (false, Some(span)) => quote! { <#span> },
            (false, None) => TokenStream2::new(),
        }
    }

    /// Whether the type of `a`'s value holds a node, and so the span's
    /// type: a rule or a group does, being a node, and an option or a
    /// list where what it holds does.
    fn holds_span(&self, a: u32) -> bool {
        if !self.spanned {
            return false;
        }
        match self.class[a as usize] {
            Class::Rule | Class::Group => true,
            Class::Opt => self.syms(self.rule_named(a, "some")).iter().any(|s| self.sym_holds_span(s)),
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => self.list_item(a).iter().any(|s| self.sym_holds_span(s)),
            Class::Action => unreachable!("an action holds no tree span"),
            Class::Tier => unreachable!("a tier is named by its rule"),
        }
    }

    fn sym_holds_span(&self, sym: &PlanSym) -> bool {
        matches!(*sym, PlanSym::Nt(b) if self.holds_span(b))
    }

    /// Whether the enum of `a`'s productions holds the span's type.
    fn kind_holds_span(&self, a: u32) -> bool {
        self.rules_of[a as usize].iter().any(|&r| self.syms(r).iter().any(|s| self.sym_holds_span(s)))
    }

    /// The enum of a rule's productions: the rule's own type, or with
    /// spans `{Rule}Kind`, the rule's type being the struct that holds it.
    fn kind_ident(&self, a: u32) -> Ident {
        let id = self.enum_ident(a);
        match self.spanned {
            true => Ident::new(&format!("{id}Kind"), id.span()),
            false => id,
        }
    }

    fn kind_ty(&self, a: u32) -> TokenStream2 {
        let id = self.kind_ident(a);
        let params = self.params(self.borrows[a as usize], self.kind_holds_span(a), false);
        quote! { #id #params }
    }

    /// The names of production `r`'s symbols, where it names them.
    fn names(&self, r: u32) -> Option<&[Option<String>]> {
        let nt = &self.plan.nonterminals()[self.plan.rule_lhs(r) as usize];
        let label = self.plan.rule_prod(r)?;
        self.spans.lowered.fields.iter().find(|(n, l, _)| n == nt && l == label).map(|(_, _, names)| &names[..])
    }

    /// A rule of one production with no label: a struct of its fields,
    /// where a rule of more is an enum.
    fn is_struct(&self, a: u32) -> bool {
        self.class[a as usize] == Class::Rule
            && matches!(self.rules_of[a as usize][..], [r] if self.plan.rule_prod(r).is_some_and(|l| l.is_empty()))
    }

    /// The field of each carrier of production `r`, in order, where it
    /// names them; `None` where it names none.
    fn field_idents(&self, r: u32) -> Option<Vec<Ident>> {
        let names = self.names(r)?;
        Some(
            self.syms(r)
                .iter()
                .zip(names)
                .filter(|(sym, _)| self.carries(sym))
                .map(|(_, name)| field_ident(name.as_deref().expect("checked: every carrier is named")).expect("checked"))
                .collect(),
        )
    }

    /// Whether `holder` keeps `inner` behind a box.
    fn needs_box(&self, inner: u32, holder: u32) -> bool {
        self.boxed.contains(&(holder, inner))
    }

    /// The type of one nonterminal's value.
    fn ty(&self, a: u32) -> TokenStream2 {
        match self.class[a as usize] {
            Class::Rule | Class::Group => self.enum_ty(a),
            Class::Opt => {
                let some = self.syms(self.rule_named(a, "some"));
                if !self.any_carrier(&some) {
                    return quote! { bool };
                }
                let body = self.seq_ty(&some, self.place_in(a));
                quote! { ::core::option::Option<#body> }
            }
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => {
                let item = self.list_item(a);
                if !self.any_carrier(&item) {
                    return quote! { usize };
                }
                let body = self.seq_ty(&item, Place::Heap);
                quote! { ::std::vec::Vec<#body> }
            }
            Class::Action => unreachable!("an action has no tree type"),
            Class::Tier => unreachable!("a tier is named by its rule"),
        }
    }

    fn sym_ty(&self, sym: &PlanSym, place: Place) -> Option<TokenStream2> {
        match *sym {
            PlanSym::Term(col) => {
                matches!(self.plan.term(col), ExpectedTerm::Term(Term::Payload(_))).then(|| quote! { &'i Text })
            }
            PlanSym::Nt(b) => {
                let t = self.ty(b);
                Some(match place {
                    Place::In(h) if self.is_enum(b) && self.needs_box(b, h) => {
                        quote! { ::std::boxed::Box<#t> }
                    }
                    _ => t,
                })
            }
        }
    }

    /// `()`, `T` or `(T, U, …)` for the symbols that carry something.
    fn seq_ty(&self, syms: &[PlanSym], place: Place) -> TokenStream2 {
        let tys: Vec<_> = syms.iter().filter_map(|s| self.sym_ty(s, place)).collect();
        match tys.len() {
            0 => quote! { () },
            1 => tys.into_iter().next().expect("one"),
            _ => quote! { (#(#tys),*) },
        }
    }
}


/// `pub mod ast`, or why this grammar can't have one.
pub(super) fn ast_mod(
    plan: &MacroPlan<'_>,
    start: u32,
    runtime: &TokenStream2,
    one_pass: bool,
    tokens: &syn::Path,
    spans: &NameSpans<'_>,
    ignored: &[Ident],
    nesting: Option<u32>,
    spanned: bool,
) -> Result<TokenStream2, String> {
    let model = AstModel::of(plan, start, spans, spanned)?;
    let types = model.types()?;
    let fold = model.fold_actions(nesting, runtime);
    let leaves = model.leaves();
    Ok(model.entry_points(runtime, one_pass, tokens, ignored, nesting, &types, &fold, &leaves))
}

/// The grammar as its tree is written from, the walk of it run once:
/// every nonterminal's class, name and rules, what each enum holds by
/// value, where a box goes, and which types borrow. The emitters below
/// read it.
struct AstModel<'a, 'g> {
    /// The start rule's nonterminal.
    start: u32,
    /// The plan's nonterminals, by index.
    nts: &'a [&'g str],
    /// How many nonterminals there are.
    n: usize,
    /// What each nonterminal is, as the lowering says it, and of which
    /// rule.
    origin: Vec<(&'a str, Made)>,
    /// The analysis: the classes, names, boxes and borrows, and the
    /// plan and spans they were made of.
    cx: Cx<'a, 'g>,
}

/// One nonterminal's value stack, `s3` the third's.
fn stack(a: u32) -> Ident {
    format_ident!("s{}", a)
}

/// A rule's production complete, as the method its reduction calls,
/// `r7` the seventh rule's: the tape fold, the direct reduction sink and
/// the descent call it where the production finishes, so all build one
/// tree by one piece of code.
fn action(r: u32) -> Ident {
    format_ident!("r{}", r)
}

/// What the fold's emission is: the value stacks the `Build` holds, a
/// field of each, the arms shared by the tape and direct reduction walks,
/// and the action methods a reduction calls.
struct FoldOut {
    stacks: Vec<Ident>,
    stack_fields: Vec<TokenStream2>,
    arms: Vec<TokenStream2>,
    actions: Vec<TokenStream2>,
}

/// What the leaves' emission is: a function a nonterminal, and the one
/// of the start rule.
struct LeavesOut {
    leaf_fns: Vec<TokenStream2>,
    root_leaves: Ident,
}

impl<'a, 'g> AstModel<'a, 'g> {
    /// The walk: what every nonterminal is and is named, what each enum
    /// holds by value, where a box must go and which types borrow, and
    /// every refusal a grammar whose tree can't be written says here
    /// and not while it is emitted.
    fn of(
        plan: &'a MacroPlan<'g>,
        start: u32,
        spans: &'a NameSpans<'a>,
        spanned: bool,
    ) -> Result<AstModel<'a, 'g>, String> {
    let nts = plan.nonterminals();
    let n = nts.len();
    let origin: Vec<(&str, Made)> = nts.iter().map(|name| spans.lowered.origin(name)).collect();
    let class: Vec<Class> = origin.iter().map(|&(_, made)| class_of(made)).collect();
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
    let mut parent = vec![None; n];
    for r in 1..plan.rules() as u32 {
        let lhs = canon[plan.rule_lhs(r) as usize];
        if class[lhs as usize] == Class::Action {
            continue;
        }
        for sym in surface_syms(plan, &spans.lowered, r) {
            if let PlanSym::Nt(b) = sym {
                if b != lhs && !matches!(class[b as usize], Class::Rule | Class::Action | Class::Tier) {
                    parent[b as usize] = Some(lhs);
                }
            }
        }
    }

    // A group a field holds is named by the field: `op:( … )` in rule
    // `expr` is `ExprOp`, where no other group would be.
    let mut group_names: Vec<Option<String>> = vec![None; n];
    {
        let mut proposed: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for r in 1..plan.rules() as u32 {
            let nt = &nts[plan.rule_lhs(r) as usize];
            let Some(label) = plan.rule_prod(r) else { continue };
            let Some((_, _, fields)) = spans.lowered.fields.iter().find(|(n, l, _)| n == nt && l == label) else { continue };
            for (sym, name) in surface_syms(plan, &spans.lowered, r).iter().zip(fields) {
                if let (PlanSym::Nt(b), Some(name)) = (sym, name)
                    && class[*b as usize] == Class::Group
                {
                    let rule = origin[*b as usize].0;
                    proposed.entry(format!("{}{}", camel(rule), camel(name))).or_default().push(*b as usize);
                }
            }
        }
        for (name, groups) in proposed {
            if let [only] = groups[..] {
                group_names[only] = Some(name);
            }
        }
    }

    // Names, and that no two types share one.
    let mut names = vec![String::new(); n];
    let mut taken: BTreeMap<String, &str> = BTreeMap::new();
    for (a, name) in nts.iter().enumerate() {
        let type_name = match class[a] {
            Class::Rule => camel(name),
            Class::Group => match &group_names[a] {
                Some(named) => named.clone(),
                None => match origin[a] {
                    (rule, Made::Group(n)) => format!("{}Group{n}", camel(rule)),
                    _ => unreachable!("a group's class is of `Made::Group`"),
                },
            },
            _ => continue,
        };
        let kind = spanned.then(|| format!("{type_name}Kind"));
        for type_name in std::iter::once(&type_name).chain(&kind) {
            if let Some(other) = taken.insert(type_name.clone(), name) {
                return Err(format!(
                    "`ast`: rules `{other}` and `{name}` would both be the type `{type_name}`"
                ));
            }
        }
        names[a] = type_name;
    }

    for reserved in ["Root", "Text", "Leaf", "Build", "SpanRepr", "Self"] {
        if let Some(other) = taken.get(reserved) {
            return Err(format!(
                "`ast`: rule `{other}` would be the type `{reserved}`, which is reserved by `ast`"
            ));
        }
    }
    if spanned && let Some(other) = taken.get("Span") {
        return Err(format!("`ast`: rule `{other}` would be the type `Span`, which is the tree's own"));
    }
    let sparam = ["S", "Sp", "SpanOf"]
        .into_iter()
        .map(str::to_string)
        .chain((0usize..).map(|i| format!("SpanOf{i}")))
        .find(|p| !taken.contains_key(p))
        .unwrap();
    let sparam = format_ident!("{}", sparam);
    let mut cx = Cx { plan, class, canon, rules_of, parent, inline: vec![BTreeSet::new(); n], boxed: BTreeSet::new(), borrows: vec![false; n], names, spans, spanned, sparam };

    // A separator that carries text would be dropped from a `Vec` of
    // items, and a tree that forgets input is not this one.
    for a in 0..n as u32 {
        if cx.class[a as usize] == Class::Trail {
            let mut syms = cx.syms(cx.rule_named(a, "more"));
            syms.pop();
            let between = syms.split_off(cx.list_item(a).len());
            if cx.any_carrier(&between) {
                let rule = origin[a as usize].0;
                return Err(format!(
                    "`ast`: a `sep_trailing` list in rule `{rule}` has a separator that carries text or a \
                     rule, which a `Vec` of items would drop; write the list out as rules"
                ));
            }
        }
        if cx.class[a as usize] == Class::Tail {
            let mut syms = cx.syms(cx.rule_named(a, "more"));
            syms.pop();
            let item = cx.list_item(a).len();
            syms.truncate(syms.len() - item);
            if cx.any_carrier(&syms) {
                let rule = origin[a as usize].0;
                return Err(format!(
                    "`ast`: a `sep` list in rule `{rule}` has a separator that carries text or a \
                     rule, which a `Vec` of items would drop; write the list out as rules"
                ));
            }
        }
    }

    // What each enum holds by value: its productions' symbols, through
    // options and not through lists.
    fn held(cx: &Cx<'_, '_>, a: u32, out: &mut BTreeSet<u32>) {
        for &r in &cx.rules_of[a as usize] {
            for sym in cx.syms(r) {
                if let PlanSym::Nt(b) = sym {
                    match cx.class[b as usize] {
                        Class::Rule | Class::Group => {
                            out.insert(b);
                        }
                        Class::Opt => held(cx, b, out),
                        Class::Action | Class::Rep | Class::Sep | Class::Tail | Class::Trail | Class::Tier => {}
                    }
                }
            }
        }
    }
    for a in 0..n as u32 {
        if cx.is_enum(a) {
            let mut out = BTreeSet::new();
            held(&cx, a, &mut out);
            cx.inline[a as usize] = out;
        }
    }

    // Where the boxes go: depth first from the start, then from whatever
    // it doesn't reach, boxing each edge back to an enum still open.
    {
        fn walk(a: u32, inline: &[BTreeSet<u32>], state: &mut [u8], boxed: &mut BTreeSet<(u32, u32)>) {
            state[a as usize] = 1;
            for &b in &inline[a as usize] {
                match state[b as usize] {
                    0 => walk(b, inline, state, boxed),
                    1 => {
                        boxed.insert((a, b));
                    }
                    _ => {}
                }
            }
            state[a as usize] = 2;
        }
        let mut state = vec![0u8; n];
        let mut boxed = BTreeSet::new();
        for a in std::iter::once(start).chain(0..n as u32) {
            if cx.is_enum(a) && state[a as usize] == 0 {
                walk(a, &cx.inline, &mut state, &mut boxed);
            }
        }
        cx.boxed = boxed;
    }

    // Which types borrow: a payload anywhere below, to a fixed point.
    loop {
        let mut changed = false;
        for r in 1..plan.rules() as u32 {
            let lhs = cx.lhs(r) as usize;
            if cx.borrows[lhs] {
                continue;
            }
            let any = cx.syms(r).iter().any(|s| match *s {
                PlanSym::Term(col) => matches!(plan.term(col), ExpectedTerm::Term(Term::Payload(_))),
                PlanSym::Nt(b) => cx.borrows[b as usize],
            });
            if any {
                cx.borrows[lhs] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // ---- what names a production's symbols have: every carrier or none,
    // and nothing that carries nothing.
    for a in 0..n as u32 {
        if !cx.is_enum(a) {
            continue;
        }
        let rule = origin[a as usize].0;
        for &r in &cx.rules_of[a as usize] {
            let label = plan.rule_prod(r).expect("a production");
            let syms = cx.syms(r);
            match cx.names(r) {
                Some(names) => {
                    for (sym, name) in syms.iter().zip(names) {
                        match (cx.carries(sym), name) {
                            (false, Some(name)) => {
                                return Err(format!(
                                    "`ast`: `{name}` names a symbol of `{rule}` that carries nothing: an exact terminal is in no field"
                                ));
                            }
                            (true, None) => {
                                let which = if label.is_empty() { format!("`{rule}`") } else { format!("production `{label}` of `{rule}`") };
                                return Err(format!(
                                    "`ast`: {which} names some of its symbols and not all that carry something: name each, `name:symbol`, or none"
                                ));
                            }
                            (true, Some(name)) => {
                                field_ident(name)?;
                                if spanned && cx.is_struct(a) && name == "span" {
                                    return Err(format!("`ast`: `span` is the node's own, and no field of `{rule}`"));
                                }
                            }
                            (false, None) => {}
                        }
                    }
                }
                None if cx.is_struct(a) && cx.any_carrier(&syms) => {
                    return Err(format!(
                        "`ast`: `{rule}` has one production and no label, so it is a struct: name what it holds, \
                         `name:symbol`, or label the production, `= \"{rule}\"`"
                    ));
                }
                None => {}
            }
        }
    }
        Ok(AstModel { start, nts, n, origin, cx })
    }

    /// The tree's types: an enum a rule and a group, a variant a
    /// production, a struct where a rule has one production with no
    /// label.
    fn types(&self) -> Result<Vec<TokenStream2>, String> {
        let (cx, nts, origin, spanned, plan, n) = (&self.cx, self.nts, &self.origin, self.cx.spanned, self.cx.plan, self.n);
    let mut types = Vec::new();
    for a in 0..n as u32 {
        if !cx.is_enum(a) {
            continue;
        }
        let ty = cx.enum_ty(a);
        if cx.is_struct(a) {
            let r = cx.rules_of[a as usize][0];
            let names = cx.field_idents(r).unwrap_or_default();
            let tys: Vec<_> = cx.syms(r).iter().filter_map(|s| cx.sym_ty(s, Place::In(a))).collect();
            let doc = format!("Rule `{}`, of one production.", nts[a as usize]);
            let (sp, life) = (&cx.sparam, cx.borrows[a as usize]);
            let header = |bound: TokenStream2| match life {
                true => quote! { <'i, #sp: #bound> },
                false => quote! { <#sp: #bound> },
            };
            let (impl_lt, impl_eq, _) =
                (header(quote! { ::core::marker::Copy }), header(quote! { ::core::cmp::PartialEq }), header(quote! { ::core::default::Default }));
            let (id, decl) = (cx.enum_ident(a), cx.params(life, true, true));
            types.push(if spanned {
                quote! {
                    #[doc = #doc]
                    ///
                    /// Two are equal when their fields are, wherever they stood.
                    #[derive(::core::clone::Clone, ::core::fmt::Debug)]
                    pub struct #id #decl {
                        /// Where it stood: its first token's first byte to its
                        /// last token's end; `()` in a tree of no places.
                        pub span: #sp,
                        #(pub #names: #tys,)*
                    }

                    impl #impl_lt #ty {
                        /// Where it stood: its first token's first byte to its
                        /// last token's end.
                        #[inline]
                        pub fn span(&self) -> #sp {
                            self.span
                        }
                    }

                    impl #impl_eq ::core::cmp::PartialEq for #ty {
                        fn eq(&self, other: &Self) -> bool {
                            true #(&& self.#names == other.#names)*
                        }
                    }
                }
            } else {
                quote! {
                    #[doc = #doc]
                    #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::cmp::PartialEq)]
                    pub struct #ty {
                        #(pub #names: #tys,)*
                    }
                }
            });
            continue;
        }
        let mut seen = BTreeSet::new();
        let mut variants = Vec::new();
        for &r in &cx.rules_of[a as usize] {
            let label = plan.rule_prod(r).expect("no nonterminal owns rule 0");
            let v = camel(label);
            if v == "Self" {
                return Err(format!(
                    "`ast`: production `{label}` of `{}` would be the variant `Self`, which is reserved by Rust",
                    nts[a as usize]
                ));
            }
            if !seen.insert(v.clone()) {
                return Err(format!(
                    "`ast`: two productions of `{}` would both be the variant `{v}`",
                    nts[a as usize]
                ));
            }
            let v = cx.variant(label);
            let fields: Vec<_> =
                cx.syms(r).iter().filter_map(|s| cx.sym_ty(s, Place::In(a))).collect();
            let doc = format!("`{}`, production `{label}`.", nts[a as usize]);
            variants.push(match cx.field_idents(r) {
                _ if fields.is_empty() => quote! { #[doc = #doc] #v },
                Some(names) => quote! { #[doc = #doc] #v { #(#names: #fields),* } },
                None => quote! { #[doc = #doc] #v(#(#fields),*) },
            });
        }
        let doc = match cx.class[a as usize] {
            Class::Rule => format!("Rule `{}`.", nts[a as usize]),
            _ => format!(
                "A group in rule `{}`, one variant per alternative.",
                origin[a as usize].0
            ),
        };
        if spanned {
            let kind = cx.kind_ty(a);
            let (sp, life) = (&cx.sparam, cx.borrows[a as usize]);
            let header = |bound: TokenStream2| match life {
                true => quote! { <'i, #sp: #bound> },
                false => quote! { <#sp: #bound> },
            };
            let (impl_lt, impl_eq, impl_default) =
                (header(quote! { ::core::marker::Copy }), header(quote! { ::core::cmp::PartialEq }), header(quote! { ::core::default::Default }));
            let (id, decl) = (cx.enum_ident(a), cx.params(life, true, true));
            let (kind_id, kind_decl) = (cx.kind_ident(a), cx.params(life, cx.kind_holds_span(a), true));
            let kind_doc = format!("{doc} One variant a production: what [`{}`] is.", cx.enum_ident(a));
            types.push(quote! {
                #[doc = #doc]
                ///
                /// Two are equal when their `kind`s are, wherever they stood.
                #[derive(::core::clone::Clone, ::core::fmt::Debug)]
                pub struct #id #decl {
                    /// Where it stood: its first token's first byte to its
                    /// last token's end; `()` in a tree of no places.
                    pub span: #sp,
                    pub kind: #kind,
                }

                impl #impl_lt #ty {
                    /// Where it stood: its first token's first byte to its
                    /// last token's end.
                    #[inline]
                    pub fn span(&self) -> #sp {
                        self.span
                    }
                }

                impl #impl_eq ::core::cmp::PartialEq for #ty {
                    fn eq(&self, other: &Self) -> bool {
                        self.kind == other.kind
                    }
                }

                /// A node of no place, for a tree made by hand.
                impl #impl_default ::core::convert::From<#kind> for #ty {
                    fn from(kind: #kind) -> Self {
                        Self { span: ::core::default::Default::default(), kind }
                    }
                }

                #[doc = #kind_doc]
                #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::cmp::PartialEq)]
                pub enum #kind_id #kind_decl {
                    #(#variants),*
                }
            });
        } else {
            types.push(quote! {
                #[doc = #doc]
                #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::cmp::PartialEq)]
                pub enum #ty {
                    #(#variants),*
                }
            });
        }
    }
        Ok(types)
    }

    /// The fold: one value stack per nonterminal, and one of where each
    /// value on them started, since a reduction says only where it
    /// ended.
    fn fold_actions(&self, nesting: Option<u32>, runtime: &TokenStream2) -> FoldOut {
        let (cx, nts, plan, spanned, n) = (&self.cx, self.nts, self.cx.plan, self.cx.spanned, self.n);
    // `nesting N;`: how deep each value is goes beside where it started,
    // and the fold stops at the first one past the limit.
    let pop_depth = nesting.map(|_| quote! { deep = deep.max(depths.pop().expect("one depth per value")); });

    // A tier's values are its rule's, on its rule's stack.
    let own = |a: &u32| !matches!(cx.class[*a as usize], Class::Action | Class::Tier);
    let stacks: Vec<Ident> = (0..n as u32).filter(own).map(stack).collect();
    let stack_fields: Vec<TokenStream2> = (0..n as u32).filter(own).map(|a| {
        let s = stack(a);
        let t = if cx.counted(a) { quote! { usize } } else { cx.ty(a) };
        quote! { #s: ::std::vec::Vec<#t>, }
    })
    .collect();

    let mut arms = Vec::new();
    let mut actions = Vec::new();
    for r in 1..plan.rules() as u32 {
        let a = cx.lhs(r);
        let syms = cx.syms(r);
        if cx.class[a as usize] == Class::Action {
            let id = r as u16;
            arms.push(quote! { #id => {} });
            continue;
        }
        if cx.is_next(r) {
            let (id, act) = (r as u16, action(r));
            arms.push(quote! { #id => {} });
            actions.push(quote! {
                /// A tier's value is the next tier's: nothing to make.
                #[inline]
                pub(super) fn #act(&mut self, _end: u32) {}
            });
            continue;
        }
        // Right to left: the values come off their stacks in that order,
        // and a token's index is counted back from the reduction's end.
        let is_list = matches!(cx.class[a as usize], Class::Rep | Class::Sep | Class::Tail | Class::Trail);
        // `more: … self` in a repetition or a tail, `some: item tail` in
        // a list. Nothing else can end in either: a repetition is named
        // only by its own `more`, a tail only by its list and itself.
        let continues = is_list
            && match (cx.class[a as usize], syms.last()) {
                (Class::Sep, Some(PlanSym::Nt(b))) => cx.class[*b as usize] == Class::Tail,
                (_, Some(PlanSym::Nt(b))) => *b == a,
                _ => false,
            };
        let mut takes = Vec::new();
        let mut vals: Vec<Option<Ident>> = vec![None; syms.len()];
        for (d, sym) in syms.iter().enumerate().rev() {
            match *sym {
                PlanSym::Term(col) => {
                    takes.push(quote! { pos -= 1; });
                    if matches!(plan.term(col), ExpectedTerm::Term(Term::Payload(_))) {
                        let v = format_ident!("v{}", d);
                        takes.push(quote! {
                            let #v: &'i Text = {
                                let (s, e) = spans[pos as usize];
                                &input[s as usize..e as usize]
                            };
                        });
                        vals[d] = Some(v);
                    }
                }
                PlanSym::Nt(b) => {
                    let (v, s) = (format_ident!("v{}", d), stack(b));
                    let rest_of_this_list = continues && d + 1 == syms.len();
                    if is_list && !rest_of_this_list && cx.drains(a).is_some() {
                        // An item of a list that takes its items in one
                        // slice: it stays where it is.
                        takes.push(quote! { pos = starts.pop().expect("one start per value"); #pop_depth });
                        continue;
                    }
                    let taken = match cx.drains(b).filter(|_| !rest_of_this_list && cx.class[b as usize] != Class::Tail) {
                        // A finished list of that kind: its count, and
                        // that many off the top of its items' stack. Now,
                        // before a symbol to the left takes from the same
                        // stack.
                        Some(items) => {
                            let items = stack(items);
                            quote! {
                                {
                                    let n = #s.pop().expect("a child is reduced before its parent");
                                    #items.split_off(#items.len() - n)
                                }
                            }
                        }
                        None => quote! { #s.pop().expect("a child is reduced before its parent") },
                    };
                    takes.push(quote! {
                        let #v = #taken;
                        pos = starts.pop().expect("one start per value");
                        #pop_depth
                    });
                    vals[d] = Some(v);
                }
            }
        }
        // A value as its holder keeps it: a finished list turned the
        // right way round, a boxed enum boxed.
        let finished = |d: usize, place: Place, cx: &Cx<'_, '_>| -> TokenStream2 {
            let v = vals[d].as_ref().expect("a carrier");
            match syms[d] {
                PlanSym::Term(_) => quote! { #v },
                PlanSym::Nt(b) => match cx.class[b as usize] {
                    Class::Rep | Class::Sep | Class::Trail if !cx.counted(b) => {
                        quote! { { let mut l = #v; l.reverse(); l } }
                    }
                    Class::Rule | Class::Group => match place {
                        Place::In(h) if cx.needs_box(b, h) => quote! { ::std::boxed::Box::new(#v) },
                        _ => quote! { #v },
                    },
                    _ => quote! { #v },
                },
            }
        };
        let carriers = |range: std::ops::Range<usize>, place: Place, cx: &Cx<'_, '_>| -> Vec<TokenStream2> {
            range.filter(|&d| vals[d].is_some()).map(|d| finished(d, place, cx)).collect()
        };
        let tuple = |parts: Vec<TokenStream2>| match parts.len() {
            0 => quote! { () },
            1 => parts.into_iter().next().expect("one"),
            _ => quote! { (#(#parts),*) },
        };
        let label = plan.rule_prod(r).expect("no nonterminal owns rule 0");
        let value = match cx.class[a as usize] {
            Class::Action => unreachable!("an action is transparent to the tree"),
            Class::Tier => unreachable!("a tier is named by its rule"),
            Class::Rule | Class::Group => {
                let (e, k, v) = (cx.enum_ident(a), cx.kind_ident(a), cx.variant(label));
                let fields = carriers(0..syms.len(), Place::In(a), &cx);
                let names = cx.field_idents(r);
                // From the first token's start to the last one's end; a
                // production of none is empty where the one before it ends.
                let sp = &cx.sparam;
                let span = quote! {
                    span: <#sp as #runtime::span::SpanRepr>::of_tokens(spans, pos, end),
                };
                if cx.is_struct(a) {
                    let names = names.unwrap_or_default();
                    let span = spanned.then_some(span);
                    quote! { #e { #span #(#names: #fields,)* } }
                } else {
                    let kind = match names {
                        _ if fields.is_empty() => quote! { #k::#v },
                        Some(names) => quote! { #k::#v { #(#names: #fields),* } },
                        None => quote! { #k::#v(#(#fields),*) },
                    };
                    match spanned {
                        true => quote! { #e { #span kind: #kind } },
                        false => kind,
                    }
                }
            }
            Class::Opt => {
                let some = cx.syms(cx.rule_named(a, "some"));
                match (cx.any_carrier(&some), syms.is_empty()) {
                    (false, empty) => {
                        let flag = !empty;
                        quote! { #flag }
                    }
                    (true, true) => quote! { ::core::option::Option::None },
                    (true, false) => {
                        let body = tuple(carriers(0..syms.len(), cx.place_in(a), &cx));
                        quote! { ::core::option::Option::Some(#body) }
                    }
                }
            }
            // A list is a count where its items need no keeping or keep
            // themselves; otherwise it is built back to front, as the
            // reductions come, and turned round once by whoever holds it.
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => {
                let counts = cx.counted(a);
                // Everything before the continuation is the item: a tail's
                // separator is there too and carries nothing, which is
                // checked above.
                let end = if continues { syms.len() - 1 } else { syms.len() };
                let rest = continues.then(|| vals[syms.len() - 1].clone().expect("the rest of the list"));
                match (counts, syms.is_empty(), rest) {
                    (true, true, _) => quote! { 0usize },
                    (true, false, None) => quote! { 1usize },
                    (true, false, Some(rest)) => quote! { #rest + 1 },
                    (false, true, _) => quote! { ::std::vec::Vec::new() },
                    (false, false, rest) => {
                        let body = tuple(carriers(0..end, Place::Heap, &cx));
                        match rest {
                            Some(rest) => quote! { { let mut l = #rest; l.push(#body); l } },
                            None => quote! { ::std::vec![#body] },
                        }
                    }
                }
            }
        };
        let (id, s, act) = (r as u16, stack(a), action(r));
        arms.push(quote! { #id => b.#act(end), });
        let depths_field = nesting.map(|_| quote! { depths, too_deep, });
        // An enum is a level of the tree; a list or an option is in its holder's.
        let open_depth = nesting.map(|_| quote! { let mut deep = 0u32; });
        let close_depth = nesting.map(|limit| {
            let bump = u32::from(cx.is_enum(a));
            quote! {
                let deep = deep + #bump;
                depths.push(deep);
                if deep > #limit && too_deep.is_none() {
                    *too_deep = ::core::option::Option::Some(end);
                }
            }
        });
        let doc = format!(
            "`{}`'s production `{label}` is complete, its last token the one before `end`.",
            nts[a as usize]
        );
        actions.push(quote! {
            #[doc = #doc]
            #[inline]
            pub(super) fn #act(&mut self, end: u32) {
                let (input, spans): (&'i Text, &[(u32, u32)]) = (self.input, self.spans);
                let Self { starts, #depths_field #(#stacks,)* .. } = self;
                let mut pos = end;
                #open_depth
                #(#takes)*
                starts.push(pos);
                #close_depth
                #s.push(#value);
            }
        });
    }
        FoldOut { stacks, stack_fields, arms, actions }
    }

    /// The way back: a tree's terminals in input order, exact ones
    /// included, which is the tree read as the sentence it was parsed
    /// from.
    fn leaves(&self) -> LeavesOut {
        let (cx, plan, spanned, n, start) = (&self.cx, self.cx.plan, self.cx.spanned, self.n, self.start);
    let leaf_fn = |a: u32| format_ident!("leaves_{}", a);
    // The statements for a run of symbols whose carriers are bound, by
    // reference, to `b<d>`.
    let emit = |syms: &[PlanSym]| -> (Vec<Ident>, TokenStream2) {
        let mut binds = Vec::new();
        let mut code = TokenStream2::new();
        for (d, sym) in syms.iter().enumerate() {
            let b = format_ident!("b{}", d);
            match *sym {
                PlanSym::Term(col) => match plan.term(col) {
                    ExpectedTerm::Term(Term::Exact(c)) => code.extend(quote! { out(Leaf::Exact(#c)); }),
                    ExpectedTerm::Term(Term::Payload(p)) => {
                        code.extend(quote! { out(Leaf::Payload(#p, *#b)); });
                        binds.push(b);
                    }
                    ExpectedTerm::Eof => unreachable!("no rule holds the end of input"),
                },
                PlanSym::Nt(x) => {
                    let f = leaf_fn(x);
                    code.extend(quote! { #f(#b, out); });
                    binds.push(b);
                }
            }
        }
        (binds, code)
    };
    let pattern = |binds: &[Ident]| match binds.len() {
        0 => quote! { () },
        1 => {
            let b = &binds[0];
            quote! { #b }
        }
        _ => quote! { (#(#binds),*) },
    };
    let mut leaf_fns = Vec::new();
    for a in 0..n as u32 {
        if matches!(cx.class[a as usize], Class::Action | Class::Tier) {
            continue;
        }
        let (f, t) = (leaf_fn(a), cx.ty(a));
        let body = match cx.class[a as usize] {
            Class::Rule | Class::Group if cx.is_struct(a) => {
                let r = cx.rules_of[a as usize][0];
                let (binds, code) = emit(&cx.syms(r));
                let names = cx.field_idents(r).unwrap_or_default();
                let e = cx.enum_ident(a);
                quote! { let #e { #(#names: #binds,)* .. } = v; #code }
            }
            Class::Rule | Class::Group => {
                let e = cx.kind_ident(a);
                let arms = cx.rules_of[a as usize].iter().map(|&r| {
                    let v = cx.variant(plan.rule_prod(r).expect("a production"));
                    let (binds, code) = emit(&cx.syms(r));
                    match cx.field_idents(r) {
                        _ if binds.is_empty() => quote! { #e::#v => { #code } },
                        Some(names) => quote! { #e::#v { #(#names: #binds),* } => { #code } },
                        None => quote! { #e::#v(#(#binds),*) => { #code } },
                    }
                });
                let v = match spanned {
                    true => quote! { &v.kind },
                    false => quote! { v },
                };
                quote! { match #v { #(#arms)* } }
            }
            Class::Opt => {
                let (binds, code) = emit(&cx.syms(cx.rule_named(a, "some")));
                if binds.is_empty() {
                    quote! { if *v { #code } }
                } else {
                    let pat = pattern(&binds);
                    quote! { if let ::core::option::Option::Some(#pat) = v { #code } }
                }
            }
            Class::Rep => {
                let (binds, code) = emit(&cx.list_item(a));
                if binds.is_empty() {
                    quote! { for _ in 0..*v { #code } }
                } else {
                    let pat = pattern(&binds);
                    quote! { for #pat in v { #code } }
                }
            }
            // Separators between the items: one after the last is not
            // kept, the list being a `Vec` of items.
            Class::Trail => {
                let item = cx.list_item(a);
                let mut between = cx.syms(cx.rule_named(a, "more"));
                between.truncate(between.len() - 1);
                let between = between.split_off(item.len());
                let (_, sep_code) = emit(&between);
                let (binds, code) = emit(&item);
                if binds.is_empty() {
                    quote! { for i in 0..*v { if i > 0 { #sep_code } #code } }
                } else {
                    let pat = pattern(&binds);
                    quote! { for (i, #pat) in v.iter().enumerate() { if i > 0 { #sep_code } #code } }
                }
            }
            Class::Sep => {
                let item = cx.list_item(a);
                let some = cx.syms(cx.rule_named(a, "some"));
                let Some(PlanSym::Nt(tail)) = some.last().copied() else {
                    unreachable!("`some` ends in the tail")
                };
                let mut between = cx.syms(cx.rule_named(tail, "more"));
                between.truncate(between.len() - 1 - item.len());
                let (_, sep_code) = emit(&between);
                let (binds, code) = emit(&item);
                if binds.is_empty() {
                    quote! { for i in 0..*v { if i > 0 { #sep_code } #code } }
                } else {
                    let pat = pattern(&binds);
                    quote! { for (i, #pat) in v.iter().enumerate() { if i > 0 { #sep_code } #code } }
                }
            }
            // A tail is read through its list.
            Class::Action | Class::Tail | Class::Tier => continue,
        };
        let generics = match cx.holds_span(a) {
            true => {
                let sp = &cx.sparam;
                quote! { <'i, #sp> }
            }
            false => quote! { <'i> },
        };
        leaf_fns.push(quote! {
            #[allow(unused_variables, clippy::ptr_arg)]
            fn #f #generics(v: &#t, out: &mut dyn ::core::ops::FnMut(Leaf<'i>)) {
                #body
            }
        });
    }
    let root_leaves = leaf_fn(start);
        LeavesOut { leaf_fns, root_leaves }
    }

    /// The module the tree is in, and its entry points: the root type,
    /// `parse` and `parse_tokens`, the fold's `Build`, the leaves, and
    /// the recovering parse, around the types, actions and leaf
    /// functions the emitters above made.
    fn entry_points(
        &self,
        runtime: &TokenStream2,
        one_pass: bool,
        tokens: &syn::Path,
        ignored: &[Ident],
        nesting: Option<u32>,
        types: &[TokenStream2],
        fold: &FoldOut,
        leaves: &LeavesOut,
    ) -> TokenStream2 {
        let (cx, nts, plan, spanned, start) = (&self.cx, self.nts, self.cx.plan, self.cx.spanned, self.start);
        let FoldOut { stacks, stack_fields, arms, actions } = fold;
        let LeavesOut { leaf_fns, root_leaves } = leaves;
    assert!(cx.class[start as usize] == Class::Rule, "a grammar starts at a rule it names");
    let root_stack = stack(start);
    let root_ty = cx.ty(start);
    let (root_decl, root_use) = if cx.borrows[start as usize] {
        (quote! { Root<'i> }, quote! { Root<'i> })
    } else {
        (quote! { Root }, quote! { Root })
    };
    // With spans, each function is generic over what the tree keeps of
    // them, and `parse` and `parse_tokens` are `parse_as` and
    // `parse_tokens_as` keeping `Span`.
    let sp = cx.sparam.clone();
    let (root_decl, root_use, root_span) = match (spanned, cx.borrows[start as usize]) {
        (false, _) => (root_decl, root_use.clone(), root_use),
        (true, true) => (quote! { Root<'i, #sp = Span> }, quote! { Root<'i, #sp> }, quote! { Root<'i, Span> }),
        (true, false) => (quote! { Root<#sp = Span> }, quote! { Root<#sp> }, quote! { Root<Span> }),
    };
    let fgen = match spanned {
        true => quote! { <'i, #sp: #runtime::span::SpanRepr> },
        false => quote! { <'i> },
    };
    let (pt, pa) = match spanned {
        true => (format_ident!("parse_tokens_as"), format_ident!("parse_as")),
        false => (format_ident!("parse_tokens"), format_ident!("parse")),
    };
    let doc_start = format!("The tree of the start rule, `{}`.", nts[start as usize]);

    // A tree too deep is the parse's error, with nothing expected: the
    // token it is at ends the production that was a level too many.
    let too_deep_error = quote! {
        #runtime::lr::ParseError {
            pos: (end as usize).saturating_sub(1),
            expected: ::std::vec::Vec::new(),
        }
    };
    let folded = match nesting {
        None => quote! { ::core::result::Result::Ok(fold(input, spans, &tape)) },
        Some(_) => quote! { try_fold(input, spans, &tape).map_err(|end| #too_deep_error) },
    };
    let by_tape = quote! {
        /// [`parse_tokens`] by the reduce tape and [`fold`]: the same tree
        /// in two passes, kept to hold the typed reduction walk to.
        #[cold]
        pub fn parse_tokens_by_tape #fgen(
            input: &'i Text,
            spans: &[(u32, u32)],
            kinds: &[u8],
        ) -> ::core::result::Result<#root_use, #runtime::lr::ParseError<char, &'static str>> {
            ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
            let mut tape = ::std::vec::Vec::new();
            super::parse_kinds(kinds, &mut tape)?;
            #folded
        }
    };
    let parse_tokens = if one_pass {
        quote! {
            /// Parses tokens into the tree: `kinds` decide the parse and
            /// `spans` find each payload's text in `input`. One token
            /// decides every production of this grammar, so the tree is
            /// built in one pass over the kinds, each production's value
            /// made where the production ends, with no tape between. The
            /// error is the LR tier's, its `pos` an index into `kinds`:
            /// an input this pass refuses is parsed again by the LR tier
            /// for what it says of it.
            pub fn #pt #fgen(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
            ) -> ::core::result::Result<#root_use, #runtime::lr::ParseError<char, &'static str>> {
                ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                let mut b = Build::new(input, spans);
                let mut s = #runtime::source::KindSlice { kinds, at: 0 };
                let mut stack = ::std::vec::Vec::new();
                if super::__parso_ast_descend(&mut s, &mut stack, &mut b).is_ok() && s.at == kinds.len() {
                    return ::core::result::Result::Ok(b.root());
                }
                __parso_parse_tokens_direct(input, spans, kinds)
            }

            #by_tape
        }
    } else {
        quote! {
            /// Parses tokens into the tree: `kinds` decide the parse and
            /// `spans` find each payload's text in `input`. Each production's
            /// value is made where the LR tier reduces it, with no tape or
            /// generic tree between. The error is the LR tier's, its `pos`
            /// an index into `kinds`.
            pub fn #pt #fgen(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
            ) -> ::core::result::Result<#root_use, #runtime::lr::ParseError<char, &'static str>> {
                ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                __parso_parse_tokens_direct(input, spans, kinds)
            }

            #by_tape
        }
    };
    let (depth_fields, depth_news, depth_stop) = match nesting {
        Some(_) => (
            quote! { depths: ::std::vec::Vec<u32>, too_deep: ::core::option::Option<u32>, },
            quote! { depths: ::std::vec::Vec::new(), too_deep: ::core::option::Option::None, },
            quote! {
                if let ::core::option::Option::Some(end) = b.too_deep {
                    return ::core::result::Result::Err(end);
                }
            },
        ),
        None => (TokenStream2::new(), TokenStream2::new(), TokenStream2::new()),
    };
    let direct_depth_stop = match nesting {
        Some(_) => quote! {
            if let ::core::option::Option::Some(end) = b.too_deep {
                return ::core::result::Result::Err(#too_deep_error);
            }
        },
        None => TokenStream2::new(),
    };
    let direct_depth_gate = nesting.map(|_| quote! {
        if b.too_deep.is_some() {
            return;
        }
    });
    let direct_parse = quote! {
        fn __parso_parse_tokens_direct #fgen(
            input: &'i Text,
            spans: &[(u32, u32)],
            kinds: &[u8],
        ) -> ::core::result::Result<#root_use, #runtime::lr::ParseError<char, &'static str>> {
            let mut b = Build::new(input, spans);
            super::__parso_reduce_kinds(kinds, &mut |rule, end| {
                #direct_depth_gate
                match rule.0 {
                    #(#arms)*
                    _ => ::core::unreachable!("a reduction names this grammar's rules"),
                }
            })?;
            #direct_depth_stop
            ::core::result::Result::Ok(b.root())
        }
    };
    let too_deep_said = nesting.map(|limit| {
        let limit = limit as usize;
        quote! {
            if e.expected.is_empty() {
                return Error::limit(offset, "nesting", #limit);
            }
        }
    });
    let (build_decl, build_impl, build_marker, build_marker_new) = match spanned {
        true => (
            quote! { <'i, 's, #sp> },
            quote! { <'i, 's, #sp: #runtime::span::SpanRepr> Build<'i, 's, #sp> },
            quote! { _span: ::core::marker::PhantomData<#sp>, },
            quote! { _span: ::core::marker::PhantomData, },
        ),
        false => (quote! { <'i, 's> }, quote! { <'i, 's> Build<'i, 's> }, TokenStream2::new(), TokenStream2::new()),
    };
    let descend = if one_pass {
        let name = format_ident!("__parso_ast_descend");
        let (into, generics) = match spanned {
            true => (quote! { ast::Build<'_, '_, #sp> }, quote! { <#sp: #runtime::span::SpanRepr> }),
            false => (quote! { ast::Build<'_, '_> }, TokenStream2::new()),
        };
        let done = |r: u32| {
            if self.cx.class[self.cx.lhs(r) as usize] == Class::Action {
                return TokenStream2::new();
            }
            let act = action(r);
            quote! { b.#act(s.at as u32); }
        };
        crate::descent::build_fn(plan, start, &name, runtime, &into, &generics, &done)
    } else {
        TokenStream2::new()
    };

    // `ignore`: the tokens no rule sees go before the parse, the two
    // lists kept in step.
    let scan = if ignored.is_empty() {
        quote! {
            let scanned = {
                #[allow(unused_imports)]
                use super::super::*;
                #tokens::structural(input)
            };
            let scan = match scanned {
                ::core::result::Result::Ok(scan) => scan,
                ::core::result::Result::Err(e) => return ::core::result::Result::Err(e.into_syntax(input.len())),
            };
        }
    } else {
        // A comment may be the last thing there is, with nothing to end
        // it: an input that ends inside one mode, its last token one no
        // rule sees, is whole. What else is open the rules find.
        quote! {
            let scanned = {
                #[allow(unused_imports)]
                use super::super::*;
                #tokens::structural_open(input)
            };
            let (mut scan, open) = match scanned {
                ::core::result::Result::Ok(scan) => scan,
                ::core::result::Result::Err(e) => return ::core::result::Result::Err(e.into_syntax(input.len())),
            };
            {
                #[allow(unused_imports)]
                use super::super::*;
                let ignored = |kind: u8| #(kind == #tokens::#ignored)||*;
                if open > 1 || (open == 1 && !scan.kinds.last().is_some_and(|kind| ignored(*kind))) {
                    return ::core::result::Result::Err(#runtime::error::Error::unclosed(
                        input.len(),
                        if open == 1 { ::std::string::String::from("1 mode") } else { ::std::format!("{open} modes") },
                        ::core::option::Option::None,
                    ));
                }
                #[allow(unused_imports)]
                use super::super::*;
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

    let span_use = spanned.then(|| quote! {
        #[doc(no_inline)]
        pub use #runtime::span::{Span, SpanRepr};
    });
    // `parse` and `parse_tokens`, a tree with spans, beside the ones of
    // any `SpanRepr`.
    let spanned_entries = spanned.then(|| quote! {
        /// Parses `input` into the tree, each node with its [`Span`]:
        /// [`parse_as`] keeping them.
        #[inline]
        pub fn parse<'i>(input: &'i Text) -> ::core::result::Result<#root_span, #runtime::error::Error> {
            parse_as::<Span>(input)
        }

        /// Parses tokens into the tree, each node with its [`Span`]:
        /// [`parse_tokens_as`] keeping them.
        #[inline]
        pub fn parse_tokens<'i>(
            input: &'i Text,
            spans: &[(u32, u32)],
            kinds: &[u8],
        ) -> ::core::result::Result<#root_span, #runtime::lr::ParseError<char, &'static str>> {
            parse_tokens_as::<Span>(input, spans, kinds)
        }
    });
    // What a parse past its errors and the lossless tree are read with,
    // the work the runtime's: the lexer's every token, those no rule
    // sees among them.
    let tokens_of = match ignored.is_empty() {
        true => quote! { #tokens::structural(input).ok()? },
        false => quote! {{
            let (scan, open) = #tokens::structural_open(input).ok()?;
            if open > 1 || (open == 1 && !scan.kinds.last().is_some_and(|kind| IGNORED.contains(kind))) {
                return ::core::option::Option::None;
            }
            scan
        }},
    };
    let recovering = quote! {
        const IGNORED: &[u8] = {
            #[allow(unused_imports)]
            use super::super::*;
            &[#(#tokens::#ignored),*]
        };

        /// The parse past its errors and the lossless tree of this
        /// grammar, as its [`parse_recovering`] and [`lossless`] read
        /// them: with a catalogue of messages, its `recovering` and `said`.
        pub static RECOVER: #runtime::recover::Grammar<Text, super::Node, super::Prod> = #runtime::recover::Grammar {
            tables: super::__parso_tables,
            term: super::describe_expected,
            parse_kinds: super::parse_kinds,
            rule_shape: super::rule_shape,
            tokens: |input| {
                #[allow(unused_imports)]
                use super::super::*;
                let scan = #tokens_of;
                ::core::option::Option::Some((scan.kinds, scan.spans))
            },
            ignored: IGNORED,
        };

        /// Reads `input` going on past its errors, 32 at most, each
        /// repaired by the fewest tokens put in or left out where it was
        /// found: the tree as repaired, its lossless tree, and an error
        /// each, the first [`parse`]'s.
        pub fn parse_recovering<'i>(input: &'i Text) -> #runtime::recover::Repaired<'i, #root_span, super::Node, super::Prod> {
            RECOVER.recovering(input, parse(input), ::core::option::Option::None, |spans, kinds| parse_tokens(input, spans, kinds).ok())
        }

        /// The tree of `input` with every token, comment and space in
        /// it, which prints back to the input byte for byte; refused as
        /// [`parse`] refuses.
        pub fn lossless(input: &Text) -> ::core::result::Result<#runtime::lossless::Lossless<'_, super::Node, super::Prod>, #runtime::error::Error> {
            RECOVER.lossless(input, || parse(input).err())
        }
    };
    let parse_as_use = spanned.then(|| quote! { pub use self::ast::parse_as; });
    quote! {
        #descend

        pub use self::ast::parse;
        #parse_as_use

        /// The grammar's tree in types of its own: an enum per rule, a
        /// variant per production. Exact terminals are not kept, payload
        /// terminals are their text, `?` is an `Option`, `*`, `+` and
        /// `sep` a `Vec`.
        ///
        /// The tree is boxed where a rule holds itself, so dropping,
        /// comparing or printing one nested very deeply recurses that
        /// deep; the builder that makes it does not.
        pub mod ast {
            #[allow(unused_imports)]
            mod lexed {
                use super::super::super::*;
                /// What the lexer named by `tokens` reads: `str`, or
                /// `[u8]` for a byte lexer.
                pub type Text = #tokens::Text;
            }
            pub use self::lexed::Text;
            #span_use

            #(#types)*

            #[doc = #doc_start]
            pub type #root_decl = #root_ty;

            /// Parses `input` into the tree: the lexer named by `tokens`,
            /// then [`parse_tokens`]. The error says where, in bytes, and
            /// what could have stood there, by the grammar's `label`s.
            pub fn #pa #fgen(input: &'i Text) -> ::core::result::Result<#root_use, #runtime::error::Error> {
                #[allow(unused_imports)]
                use #runtime::error::Error;
                use #runtime::syntax::Lexing;
                #scan
                #pt(input, &scan.spans, &scan.kinds).map_err(|e| {
                    let (offset, found): (usize, ::core::option::Option<&Text>) = match scan.spans.get(e.pos) {
                        ::core::option::Option::Some(&(from, to)) => {
                            (from as usize, ::core::option::Option::Some(&input[from as usize..to as usize]))
                        }
                        ::core::option::Option::None => (input.len(), ::core::option::Option::None),
                    };
                    #too_deep_said
                    let explained = super::__parso_explain(&scan.kinds, e.pos);
                    let start = |pos: usize| scan.spans.get(pos).map_or(input.len(), |&(from, _)| from as usize);
                    #runtime::syntax::refusal(&explained, &__Names, start, offset, found)
                })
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

            /// Builds the tree from a reduce tape of this grammar, as
            /// `parse_kinds` writes it. `spans` are the tokens the tape
            /// was parsed from and `input` the text they index.
            ///
            /// # Panics
            /// If the tape is not one `parse_kinds` returned `Ok` for
            /// over tokens of these spans.
            #[allow(unused_variables, unused_mut, unused_assignments, clippy::let_unit_value)]
            pub fn fold #fgen(
                input: &'i Text,
                spans: &[(u32, u32)],
                tape: &[#runtime::tape::Reduction],
            ) -> #root_use {
                match try_fold(input, spans, tape) {
                    ::core::result::Result::Ok(root) => root,
                    ::core::result::Result::Err(_) => ::core::panic!("a tree nested past the grammar's `nesting`"),
                }
            }

            /// [`fold`], stopped where the tree is nested past the
            /// grammar's `nesting`, if it says one: the end of the
            /// production that was a level too many.
            #[allow(unused_variables, unused_mut, unused_assignments, clippy::let_unit_value)]
            pub fn try_fold #fgen(
                input: &'i Text,
                spans: &[(u32, u32)],
                tape: &[#runtime::tape::Reduction],
            ) -> ::core::result::Result<#root_use, u32> {
                let mut b = Build::new(input, spans);
                for red in tape {
                    let end = red.end;
                    match red.rule.0 {
                        #(#arms)*
                        _ => ::core::unreachable!("a tape holds this grammar's rules"),
                    }
                    #depth_stop
                }
                ::core::result::Result::Ok(b.root())
            }

            /// The tree while it is built: one value stack per
            /// nonterminal, and one of where each value on them started,
            /// since a completed production says only where it ended.
            #[allow(dead_code)]
            pub(super) struct Build #build_decl {
                input: &'i Text,
                spans: &'s [(u32, u32)],
                starts: ::std::vec::Vec<u32>,
                #depth_fields
                #(#stack_fields)*
                #build_marker
            }

            #[allow(unused_variables, unused_mut, unused_assignments, dead_code, clippy::let_unit_value)]
            impl #build_impl {
                pub(super) fn new(input: &'i Text, spans: &'s [(u32, u32)]) -> Self {
                    Build {
                        input,
                        spans,
                        starts: ::std::vec::Vec::new(),
                        #depth_news
                        #(#stacks: ::std::vec::Vec::new(),)*
                        #build_marker_new
                    }
                }

                /// The finished tree, the start rule being complete.
                pub(super) fn root(mut self) -> #root_use {
                    self.#root_stack.pop().expect("a parse ends in its start rule")
                }

                #(#actions)*
            }

            /// One terminal of a tree: an exact one as the grammar writes
            /// it, a payload one by its token's name with its text.
            #[derive(::core::clone::Clone, ::core::marker::Copy, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq)]
            pub enum Leaf<'i> {
                Exact(char),
                Payload(&'static str, &'i Text),
            }

            #(#leaf_fns)*

            /// The tree's terminals in input order, the exact ones it
            /// doesn't keep included: the sentence it was parsed from, as
            /// the grammar spells it. Recurses as deep as the tree nests.
            pub fn leaves #fgen(root: &#root_use, out: &mut dyn ::core::ops::FnMut(Leaf<'i>)) {
                #root_leaves(root, out)
            }

            #direct_parse

            #parse_tokens

            #recovering

            #spanned_entries
        }
    }
    }
}
#[cfg(test)]
mod tests {
    use quote::quote;

    fn refused(rules: proc_macro2::TokenStream) -> String {
        let out = crate::parser::parser_tokens(quote! {
            pub p {
                ws = [' '];
                Id = ['a'..='z']+;
                start s;
                #rules
            }
        })
        .to_string();
        assert!(out.contains("compile_error"), "{out}");
        out
    }

    #[test]
    fn names_are_on_every_carrier_or_none() {
        let out = refused(quote! { rule s { a:Id Id = "two", Id = "one" } });
        assert!(out.contains("production `two` of `s` names some of its symbols and not all that carry something"), "{out}");
        let out = refused(quote! { rule s { o:"(" a:Id ")" = "paren", Id = "one" } });
        assert!(out.contains("`o` names a symbol of `s` that carries nothing"), "{out}");
    }

    #[test]
    fn a_rule_of_one_unlabelled_production_is_a_struct_of_named_fields() {
        let out = refused(quote! { rule s { "(" Id ")" } });
        assert!(out.contains("`s` has one production and no label, so it is a struct: name what it holds"), "{out}");
        let out = refused(quote! { rule s { "(" span:Id ")" } });
        assert!(out.contains("`span` is the node's own"), "{out}");
        let out = refused(quote! { rule s { Id, "(" Id ")" = "paren" } });
        assert!(out.contains("a production with no label is its rule's only one"), "{out}");
    }

    #[test]
    fn a_name_is_on_a_production_s_own_symbols() {
        let out = refused(quote! { rule s { [a:Id] = "opt" } });
        assert!(out.contains("`a` names a part of a list or an option"), "{out}");
        let out = refused(quote! { rule s { a:Id a:Id = "two" } });
        assert!(out.contains("`a` names two symbols of one production"), "{out}");
    }
}
