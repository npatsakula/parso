//! The predictive tier: what `parso_core::gplan` decides, emitted as
//! code over dense token kinds. A nonterminal the plan calls predictive
//! becomes a recognizer that knows which production it is in from one
//! kind, with a heap stack for what it has to come back to. Nothing is
//! chosen here; the plan chose.

use std::collections::BTreeMap;

use parso_core::gplan::{ParsePlan, PlanSym};
use parso_core::lr::{Col, ExpectedTerm, Nt, Term};
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};

pub(super) type MacroPlan<'g> = ParsePlan<char, &'g str, &'g str, &'g str>;

/// The LR tables as the macros hold them: over the lowered grammar's names.
pub(super) type MacroLr<'g> = parso_core::lr::Lr<char, &'g str, &'g str, &'g str>;

pub(super) fn kind_const(col: u32) -> proc_macro2::Ident {
    format_ident!("__PARSO_DESCENT_KIND_{}", col)
}

/// The lexer kind of every terminal, named once for every recognizer.
/// Through the parent's scope and only here, as the direct LR tier does:
/// a glob import inside a recognizer could shadow its own names.
pub(super) fn kind_consts(
    plan: &MacroPlan<'_>,
    kind_of: &dyn Fn(&ExpectedTerm<char, &str>) -> TokenStream2,
) -> TokenStream2 {
    let consts = (0..plan.eof_col()).map(|c| {
        let (name, k) = (kind_const(c), kind_of(&plan.term(c)));
        quote! {
            #[allow(dead_code)]
            const #name: u8 = {
                #[allow(unused_imports)]
                use super::*;
                #k
            };
        }
    });
    quote! { #(#consts)* }
}

/// Why `nt` can't be walked top-down, for the compile error.
pub(super) fn why_not(plan: &MacroPlan<'_>, nt: u32) -> String {
    let dump = plan.dump();
    let conflicts: Vec<&str> = dump
        .lines()
        .skip_while(|l| l.trim() != "conflicts")
        .skip(1)
        .map(str::trim)
        .collect();
    format!(
        "`{}` is not decided by one token of lookahead, so it has no top-down \
         recognizer: {}",
        plan.nonterminals()[nt as usize],
        conflicts.join("; ")
    )
}

/// `choose_<name>` for a predictive nonterminal: the plan's row for it as
/// a function of one kind, and what the row accepts. A reader that maps
/// productions onto something of its own asks here which production it
/// is in and keeps only the order it reads them in.
pub(super) fn choose_fn(
    plan: &MacroPlan<'_>,
    nt: u32,
    name: &proc_macro2::Ident,
    runtime: &TokenStream2,
    prod_of: &dyn Fn(&str) -> proc_macro2::Ident,
    describe: &dyn Fn(&ExpectedTerm<char, &str>) -> String,
    label: Option<&str>,
) -> TokenStream2 {
    assert!(plan.predictive(nt), "the caller checks");
    let starts = plan.starts(nt);
    let text = match label {
        Some(l) => l.to_string(),
        None => in_words(starts.iter().map(|&c| describe(&plan.term(c))).collect()),
    };
    let arms = starts.iter().map(|&col| {
        let rule = plan.predicted(Nt(nt), Col(col)).expect("a start selects a production");
        let prod = prod_of(plan.rule_prod(rule.0 as u32).expect("no nonterminal owns rule 0"));
        let pat = if col == plan.eof_col() {
            quote! { #runtime::source::TK_END }
        } else {
            let k = kind_const(col);
            quote! { #k }
        };
        quote! { #pat => ::core::option::Option::Some(Prod::#prod), }
    });
    let terms = starts.iter().map(|&c| expected_term(plan, c, runtime));
    let choose = format_ident!("choose_{}", name);
    let choose_expected = format_ident!("choose_{}_expected", name);
    let choose_text = format_ident!("choose_{}_expected_text", name);
    let doc = format!(
        "The production of `{name}` that a token of this kind selects: the          one it begins, or an empty one it may follow. `None` where no          `{name}` can be read; [`{choose_expected}`] is what could have          been there."
    );
    quote! {
        #[doc = #doc]
        #[inline(always)]
        pub fn #choose(kind: u8) -> ::core::option::Option<Prod> {
            match kind {
                #(#arms)*
                _ => ::core::option::Option::None,
            }
        }

        /// The terminals that select a production there, in the grammar's
        /// order.
        #[cold]
        pub fn #choose_expected() -> &'static [#runtime::lr::ExpectedTerm<char, &'static str>] {
            &[#(#terms),*]
        }

        /// The same in words for a message: the rule's `label` where it
        /// has one, and the terminals' own otherwise.
        #[inline(always)]
        pub fn #choose_text() -> &'static str {
            #text
        }
    }
}

/// What a semantic walk may take as decided about the LR tier's
/// reductions of a predictive grammar: for every production, whether the
/// walk makes it as soon as its last symbol is taken, in every state it
/// is made in, and otherwise the lookaheads it is made on, the same in
/// every state. A walk that builds as it descends runs each production's
/// method where the walk makes its reduction, so it has to know both.
///
/// A rule of no symbol is made where the plan selects it, on the
/// lookaheads that may follow it where it stands; `precise` says which of
/// those a walk has to find the same in every state (a positioned action's,
/// which stands in one place), and the rest are read of the context.
///
/// `None` where the tables don't say one thing of a production: a
/// one-symbol rule the walk makes without a lookahead in one state and on
/// one in another, a rule made on different lookaheads in different
/// states, or a precise empty one the plan selects differently. Such a
/// grammar keeps the LR walk for its semantics.
#[derive(Debug)]
pub(super) struct Schedule {
    of: Vec<Decision>,
}

#[derive(Debug)]
pub(super) enum Decision {
    /// Made as the last symbol is taken, whatever the next token is: a
    /// rule of one symbol in a state that makes it and nothing else.
    Eager,
    /// Made on a lookahead of these columns, which every state that makes
    /// it agrees on.
    Lazy(Vec<u32>),
    /// A rule of no symbol, made where the plan selects it: on what may
    /// follow it where it stands, which the walk reads of its parent.
    Empty,
}

impl Schedule {
    pub(super) fn of(&self, rule: u32) -> &Decision {
        &self.of[rule as usize]
    }
}

/// The schedule of a predictive grammar's productions as its LR tables
/// make them, or `None` where the grammar is not predictive or the tables
/// make a production differently in different states. `precise` says
/// whether a rule's empty production has to be made on the same lookaheads
/// everywhere.
pub(super) fn schedule(
    plan: &MacroPlan<'_>,
    lr: &MacroLr<'_>,
    precise: &dyn Fn(u32) -> bool,
) -> Option<Schedule> {
    use parso_core::lr::{Action, Col, RuleId};
    if !plan.is_ll1() {
        return None;
    }
    let tables = lr.plan();
    let (states, cols) = (tables.states(), tables.cols());
    // The rule a state makes whatever comes next, of one symbol: the one
    // the walk makes without a lookahead, as `ParseIr::of` has it.
    let mut alone: Vec<Option<u32>> = vec![None; states];
    for s in 0..states {
        let mut first: Option<u32> = None;
        let mut same = true;
        for c in 0..cols {
            match tables.action(s, Col(c as u32)) {
                Action::Error => {}
                Action::Reduce(r) => match first {
                    None => first = Some(r),
                    Some(f) if f == r => {}
                    Some(_) => same = false,
                },
                Action::Shift(_) | Action::Accept => same = false,
            }
        }
        if let Some(r) = first
            && same
            && tables.rule_len(RuleId(r as u16)) == 1
        {
            alone[s] = Some(r);
        }
    }
    // Every rule: the states that make it, whether each makes it alone,
    // and on which lookaheads.
    let mut seen: Vec<Vec<(bool, Vec<u32>)>> = vec![Vec::new(); plan.rules()];
    for s in 0..states {
        let mut made: Vec<(u32, Vec<u32>)> = Vec::new();
        for c in 0..cols {
            if let Action::Reduce(r) = tables.action(s, Col(c as u32)) {
                match made.iter_mut().find(|(rule, _)| *rule == r) {
                    Some((_, cs)) => cs.push(c as u32),
                    None => made.push((r, vec![c as u32])),
                }
            }
        }
        for (r, cs) in made {
            seen[r as usize].push((alone[s] == Some(r), cs));
        }
    }
    let mut of = Vec::with_capacity(plan.rules());
    for r in 0..plan.rules() as u32 {
        let made = &seen[r as usize];
        let decision = if plan.rule_syms(r).is_empty() {
            // Made where the plan selects it. A precise one, one place:
            // the tables and the plan have to agree on where that is.
            let selected: Vec<u32> = (0..plan.eof_col() + 1)
                .filter(|&c| plan.predicted(parso_core::lr::Nt(plan.rule_lhs(r)), Col(c)) == Some(RuleId(r as u16)))
                .collect();
            if made.iter().all(|(_, cs)| *cs == selected) {
                Decision::Empty
            } else if precise(r) {
                return None;
            } else {
                Decision::Empty
            }
        } else {
            match made.as_slice() {
                [] => Decision::Lazy(Vec::new()),
                _ if made.iter().all(|&(alone, _)| alone) => Decision::Eager,
                _ if made.iter().all(|&(alone, _)| !alone) => {
                    // One set of lookaheads, the same wherever it is made.
                    let cs = &made[0].1;
                    if made.iter().any(|(_, other)| other != cs) {
                        return None;
                    }
                    Decision::Lazy(cs.clone())
                }
                _ => return None,
            }
        };
        of.push(decision);
    }
    Some(Schedule { of })
}

/// `a`, `a or b`, `a, b or c`, cut at six.
pub(super) fn in_words(mut parts: Vec<String>) -> String {
    if parts.len() > 6 {
        parts.truncate(6);
        parts.push("...".to_string());
    }
    let n = parts.len();
    parts.iter().enumerate().fold(String::new(), |acc, (i, p)| match i {
        0 => p.clone(),
        _ if i + 1 == n => format!("{acc} or {p}"),
        _ => format!("{acc}, {p}"),
    })
}

pub(super) fn expected_term(plan: &MacroPlan<'_>, col: u32, runtime: &TokenStream2) -> TokenStream2 {
    match plan.term(col) {
        ExpectedTerm::Term(Term::Exact(e)) => quote! { #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Exact(#e)) },
        ExpectedTerm::Term(Term::Payload(p)) => quote! { #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Payload(#p)) },
        ExpectedTerm::Eof => quote! { #runtime::lr::ExpectedTerm::Eof },
    }
}

/// `skip_<name>` for a predictive nonterminal: one derivation of it
/// recognized and passed over, and the table of what it expected where.
///
/// States are the nonterminals' entries and the positions inside
/// productions something has to return to or check a terminal at. Each
/// state reads one kind and then runs as far as that kind decides: a
/// nonterminal in last position is a jump, a production that completes
/// without another read returns at expansion time, and so a list written
/// as `item rest` loops in place with nothing pushed, and only nesting
/// that is still open at the next read grows the stack.
pub(super) fn skip_fn(
    plan: &MacroPlan<'_>,
    entry: u32,
    name: &proc_macro2::Ident,
    runtime: &TokenStream2,
) -> TokenStream2 {
    let Machine { arms, rows, first } = machine(plan, entry, runtime, None);
    let skip = format_ident!("skip_{}", name);
    let skip_expected = format_ident!("skip_{}_expected", name);
    let doc = format!(
        "Recognizes one `{name}` and passes over it, reading kinds alone: \
         the grammar's own verdict on what it skips. `stack` is scratch \
         space the caller keeps between calls; it is left as it was found. \
         On a failure the stream is at the kind that didn't fit and the \
         error is the state, which [`{skip_expected}`] turns into what was \
         expected there."
    );
    quote! {
        #[doc = #doc]
        pub fn #skip<S: #runtime::source::Kinds>(
            s: &mut S,
            stack: &mut ::std::vec::Vec<u16>,
        ) -> ::core::result::Result<(), u16> {
            let base = stack.len();
            let mut state: u16 = #first;
            loop {
                match state {
                    #(#arms)*
                    _ => ::core::unreachable!("states are closed under the plan"),
                }
            }
        }

        /// What the recognizer expected in the state it failed in. Where an
        /// empty production was taken on the way to that state, what the
        /// production could have started with is not in the list: the
        /// position is exact, the list is the state's own.
        #[cold]
        pub fn #skip_expected(
            state: u16,
        ) -> &'static [#runtime::lr::ExpectedTerm<char, &'static str>] {
            const ROWS: &[&[#runtime::lr::ExpectedTerm<char, &'static str>]] = &[#(#rows)*];
            ROWS[state as usize]
        }
    }
}

/// The same walk building as it goes: where a production completes, the
/// code `done` gives for its rule runs, with the cursor just past the
/// production's last token. Productions complete in the order the LR tier
/// reduces them, children before their parent and left before right, so
/// what folds a reduce tape can be run from here with no tape. `s` is a
/// [`KindSlice`](parso_core::source::KindSlice), whose `at` is where the
/// cursor is, and `b` whatever `done`'s code builds into.
///
/// It differs from the recognizer in one way: a rule in last position is
/// come back from like any other, its parent having something to do when
/// it is done, so a list written `item rest` holds a state for each item
/// until its end where the recognizer loops in place.
pub(super) fn build_fn(
    plan: &MacroPlan<'_>,
    entry: u32,
    name: &proc_macro2::Ident,
    runtime: &TokenStream2,
    into: &TokenStream2,
    generics: &TokenStream2,
    done: &dyn Fn(u32) -> TokenStream2,
) -> TokenStream2 {
    let Machine { arms, first, .. } = machine(plan, entry, runtime, Some(done));
    quote! {
        #[allow(unused_variables, clippy::all)]
        fn #name #generics(
            s: &mut #runtime::source::KindSlice<'_>,
            stack: &mut ::std::vec::Vec<u16>,
            b: &mut #into,
        ) -> ::core::result::Result<(), u16> {
            use #runtime::source::Kinds as _;
            let base = stack.len();
            let mut state: u16 = #first;
            loop {
                match state {
                    #(#arms)*
                    _ => ::core::unreachable!("states are closed under the plan"),
                }
            }
        }
    }
}

/// A walk's dispatch: an arm per state, what each state expected, and
/// the state it starts in.
struct Machine {
    arms: Vec<TokenStream2>,
    rows: Vec<TokenStream2>,
    first: u16,
}

fn machine(
    plan: &MacroPlan<'_>,
    entry: u32,
    runtime: &TokenStream2,
    done: Option<&dyn Fn(u32) -> TokenStream2>,
) -> Machine {
    assert!(plan.predictive(entry), "the caller checks");

    // The nonterminals this one reaches, itself first.
    let mut nts = vec![entry];
    let mut rules_of: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for r in 1..plan.rules() as u32 {
        rules_of.entry(plan.rule_lhs(r)).or_default().push(r);
    }
    let mut i = 0;
    while i < nts.len() {
        for &r in rules_of.get(&nts[i]).map_or(&[][..], |v| v) {
            for sym in plan.rule_syms(r) {
                if let PlanSym::Nt(b) = sym {
                    if !nts.contains(&b) {
                        nts.push(b);
                    }
                }
            }
        }
        i += 1;
    }

    // State numbers: entries, then every position past a production's
    // first symbol.
    let mut entry_state: BTreeMap<u32, u16> = BTreeMap::new();
    let mut pos_state: BTreeMap<(u32, usize), u16> = BTreeMap::new();
    let mut next = 0u16;
    for &a in &nts {
        entry_state.insert(a, next);
        next += 1;
    }
    for &a in &nts {
        for &r in rules_of.get(&a).map_or(&[][..], |v| v) {
            // A walk that builds comes back to a production's end too.
            let len = plan.rule_syms(r).len();
            for d in 1..if done.is_some() { len + 1 } else { len } {
                pos_state.insert((r, d), next);
                next = next.checked_add(1).expect("fewer than 65,536 positions");
            }
        }
    }

    let expected_row = |cols: &[u32]| -> TokenStream2 {
        let terms = cols.iter().map(|&c| expected_term(plan, c, runtime));
        quote! { &[#(#terms),*], }
    };
    let cx = Cx { plan, runtime, entry_state: &entry_state, pos_state: &pos_state, done };
    let run = |r: u32, d: usize, known: Option<u32>| cx.run(r, d, known, Vec::new(), INLINE_READS, INLINE_ARMS);

    let mut arms = Vec::new();
    let mut expected: BTreeMap<u16, TokenStream2> = BTreeMap::new();
    for &a in &nts {
        let s = entry_state[&a];
        let choices = plan.starts(a).into_iter().map(|col| {
            let rule = plan.predicted(Nt(a), Col(col)).expect("a start selects a production");
            let (pat, body) = (cx.pattern(col), run(rule.0 as u32, 0, Some(col)));
            quote! { #pat => { #body } }
        });
        let otherwise = cx.fail(s);
        arms.push(quote! {
            #s => match s.peek_kind() {
                #(#choices)*
                _ => { #otherwise }
            },
        });
        expected.insert(s, expected_row(&plan.starts(a)));
    }
    for (&(r, d), &s) in &pos_state {
        match plan.rule_syms(r).get(d).copied() {
            // The end of a production, come back to: what is done there,
            // and on to whoever is waiting.
            None => {
                let then = run(r, d, None);
                arms.push(quote! { #s => { #then } });
                expected.insert(s, expected_row(&[]));
            }
            Some(PlanSym::Term(col)) => {
                let (pat, then, otherwise) = (cx.pattern(col), run(r, d + 1, None), cx.fail(s));
                arms.push(quote! {
                    #s => if s.peek_kind() == #pat {
                        s.advance();
                        #then
                    } else {
                        #otherwise
                    },
                });
                expected.insert(s, expected_row(&[col]));
            }
            Some(PlanSym::Nt(b)) => {
                let then = run(r, d, None);
                arms.push(quote! { #s => { #then } });
                expected.insert(s, expected_row(&plan.starts(b)));
            }
        }
    }
    Machine { arms, rows: expected.into_values().collect(), first: entry_state[&entry] }
}

/// How many kinds a state may read past its own before it hands back to
/// the dispatch loop. Each read that picks a production multiplies the
/// code by the number of kinds that can start there, so this stays small;
/// two takes a `key : value` pair or a `, item` step in one state.
const INLINE_READS: u8 = 2;

/// How many ways one state's inline reads may fan out to. A rule of n
/// productions read twice in place is n² bodies in every state that
/// reaches it: 49 for JSON's seven values, and 441 for the twenty-one
/// of MessagePack, which no compiler finishes. Past this a read yields
/// to the dispatch loop as it does when the reads run out.
const INLINE_ARMS: u32 = 256;

struct Cx<'a, 'g> {
    plan: &'a MacroPlan<'g>,
    runtime: &'a TokenStream2,
    entry_state: &'a BTreeMap<u32, u16>,
    pos_state: &'a BTreeMap<(u32, usize), u16>,
    /// What a walk that builds does where a rule's production completes.
    done: Option<&'a dyn Fn(u32) -> TokenStream2>,
}

impl Cx<'_, '_> {
    fn pattern(&self, col: u32) -> TokenStream2 {
        if col == self.plan.eof_col() {
            let runtime = self.runtime;
            quote! { #runtime::source::TK_END }
        } else {
            let k = kind_const(col);
            quote! { #k }
        }
    }

    fn fail(&self, state: u16) -> TokenStream2 {
        quote! {
            stack.truncate(base);
            return ::core::result::Result::Err(#state);
        }
    }

    /// Hands back to the dispatch loop at `state`, with what the walk
    /// still has to come back to pushed, outermost first.
    fn yield_at(&self, pending: &[(u32, usize)], state: u16) -> TokenStream2 {
        let states = pending.iter().map(|p| self.pos_state[p]);
        quote! { #(stack.push(#states);)* state = #state; }
    }

    /// The walk from position `d` of rule `r`, run at expansion for as
    /// long as it can be. `known` is the lookahead when there is one:
    /// every nonterminal met while it lasts is decided now, and the
    /// terminal that consumes it is the only read. `pending` is what the
    /// walk has to come back to, kept here and not on the stack, so a
    /// production that completes inside this run returns nowhere at run
    /// time. When the lookahead is spent the run reads another kind in
    /// place while `reads` lasts, and after that yields.
    fn run(
        &self,
        mut r: u32,
        mut d: usize,
        mut known: Option<u32>,
        mut pending: Vec<(u32, usize)>,
        reads: u8,
        arms: u32,
    ) -> TokenStream2 {
        let plan = self.plan;
        let mut code = TokenStream2::new();
        loop {
            let syms = plan.rule_syms(r);
            match syms.get(d).copied() {
                None => {
                    if let Some(done) = self.done {
                        code.extend(done(r));
                    }
                    match pending.pop() {
                    Some(back) => (r, d) = back,
                    None => {
                        code.extend(quote! {
                            if stack.len() == base {
                                return ::core::result::Result::Ok(());
                            }
                            state = stack.pop().expect("above the base");
                        });
                        return code;
                    }
                    }
                }
                Some(PlanSym::Term(col)) => match known {
                    Some(k) if k == col => {
                        code.extend(quote! { s.advance(); });
                        known = None;
                        d += 1;
                    }
                    // An empty production was taken because this kind may
                    // follow it somewhere, and here it doesn't.
                    Some(_) => {
                        code.extend(self.fail(self.pos_state[&(r, d)]));
                        return code;
                    }
                    None if reads > 0 => {
                        let pat = self.pattern(col);
                        let then = self.run(r, d + 1, None, pending, reads - 1, arms);
                        let otherwise = self.fail(self.pos_state[&(r, d)]);
                        code.extend(quote! {
                            if s.peek_kind() == #pat {
                                s.advance();
                                #then
                            } else {
                                #otherwise
                            }
                        });
                        return code;
                    }
                    None => {
                        code.extend(self.yield_at(&pending, self.pos_state[&(r, d)]));
                        return code;
                    }
                },
                Some(PlanSym::Nt(b)) => {
                    // A recognizer has nothing to do after a rule in
                    // last position and never comes back to it.
                    if d + 1 < syms.len() || self.done.is_some() {
                        pending.push((r, d + 1));
                    }
                    match known {
                        Some(k) => match plan.predicted(Nt(b), Col(k)) {
                            Some(next) => (r, d) = (next.0 as u32, 0),
                            None => {
                                code.extend(self.fail(self.entry_state[&b]));
                                return code;
                            }
                        },
                        None if reads > 0 && plan.starts(b).len() as u32 <= arms => {
                            let starts = plan.starts(b);
                            let each = arms / starts.len().max(1) as u32;
                            let choices = starts.into_iter().map(|col| {
                                let rule = plan.predicted(Nt(b), Col(col)).expect("a start selects a production");
                                let pat = self.pattern(col);
                                let body = self.run(rule.0 as u32, 0, Some(col), pending.clone(), reads - 1, each);
                                quote! { #pat => { #body } }
                            });
                            let otherwise = self.fail(self.entry_state[&b]);
                            code.extend(quote! {
                                match s.peek_kind() {
                                    #(#choices)*
                                    _ => { #otherwise }
                                }
                            });
                            return code;
                        }
                        None => {
                            code.extend(self.yield_at(&pending, self.entry_state[&b]));
                            return code;
                        }
                    }
                }
            }
        }
    }
}
