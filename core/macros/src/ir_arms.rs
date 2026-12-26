//! A scanner printed from a mode's automaton: `parso_core::ir`'s rows
//! and ways as Rust, which is what `lexer!` emits.
//!
//! A state is a block of code, entered with the byte that leads to it
//! read: its way, where it has one, then a `match` of the next byte by
//! its row. A state one other leads to is written inside that state's
//! arm, so a keyword is a tree of matches and a path of single bytes one
//! compare; a state several lead to is a labelled place, the places laid
//! out as nested blocks and loops so that every jump is a `break` or a
//! `continue` and the compiler has branches where it would have had a
//! `match` of a state's number. A final state is the arm that leads to
//! it. Where the last token that ended is known as the code is written,
//! a state that ends one or a state no end comes before, it is said
//! there; elsewhere it is kept as the states are passed.
//!
//! Past a budget of states, and where the states have no such layout,
//! the walk goes on by the IR's tables, `LexIr::resume`.

use parso_core::ir::{Automaton, NEEDLES, Search, Way};
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};

/// How many of a mode's states are printed as code; the rest are
/// walked by the tables.
pub(crate) const CODED_STATES: usize = 256;
/// A run of one range this many bytes from a token's start or further
/// is passed four bytes and then by words; one nearer, a byte a step,
/// tokens being short where they start.
const WORDS_FROM: usize = 1;
/// The words a search for a string's end reads before it asks which
/// kernel the machine has.
const SEARCH_HEAD: usize = 2;
/// Final states of this many kinds on one state's row are one arm and
/// a table of their kinds.
const FINALS_BY_TABLE: usize = 3;

/// The kind of the token that ended.
pub(crate) enum Kind {
    /// Known as the code is written.
    Is(usize),
    /// An expression of it, a `u8`, one of the kinds of a class.
    In(TokenStream2, usize),
    /// An expression of it, any of the mode's.
    Any(TokenStream2),
}

/// Where the code is put: what it does with a token and without one.
/// It is written for `bytes`, the input, `start`, where the token
/// starts, inside the input, and `i`, a variable that is `start` and
/// is left where the token ends.
pub(crate) trait Site {
    /// A token of `kind` ends at `i`. The code does not come back.
    fn accept(&self, kind: Kind) -> TokenStream2;
    /// No token starts at `start`. The code does not come back.
    fn refuse(&self) -> TokenStream2;
    /// Kinds of one class are accepted by the same code.
    fn class(&self, _kind: usize) -> usize {
        0
    }
    /// `LexIr::resume` of the mode, as an expression, of `__from`, the
    /// state, the input and `i`.
    fn resume(&self) -> TokenStream2;
    fn runtime(&self) -> &TokenStream2;
    /// Whether the input is text, whole characters.
    fn text(&self) -> bool {
        true
    }
    /// The mode whose automaton it is, where `failed`, a
    /// `&mut parso_core::ir::Failed` of the whole input, is in scope:
    /// what is learnt of where walks lead nowhere.
    fn learns(&self) -> Option<usize> {
        None
    }
    /// The `&mut parso_core::ir::Failed`, where the site learns.
    fn failed(&self) -> TokenStream2 {
        quote! { failed }
    }
    /// ASCII whitespace bytes that may be folded into state 0's first-byte dispatch.
    fn ws(&self) -> Option<&[u8]> {
        None
    }
    /// Code emitted when state 0 matches a folded whitespace byte (at `i`).
    fn skip_ws(&self) -> TokenStream2 {
        quote! {}
    }
}

enum Item {
    State(usize),
    /// A knot of places with one way in, its head: a loop.
    Loop(usize, Vec<Item>),
    /// A knot with more ways in than one, under the least of its
    /// places: a `match` of which place, gone round.
    Knot(usize, Vec<usize>),
}

impl Item {
    fn head(&self) -> usize {
        match self {
            Item::State(s) | Item::Loop(s, _) | Item::Knot(s, _) => *s,
        }
    }
}

struct Printer<'a> {
    a: &'a Automaton,
    site: &'a dyn Site,
    /// By state: the bytes that lead on from it, by where, the bytes its
    /// way passes left out.
    exits: Vec<Vec<(usize, Vec<(u8, u8)>)>>,
    passes: Vec<Pass>,
    coded: Vec<bool>,
    /// A state that is a labelled place.
    root: Vec<bool>,
    /// A token may have ended before the state is come to.
    after_an_end: Vec<bool>,
    /// A walk may go on from the state as far as the input and back up,
    /// `Automaton::far`, where the site learns.
    far: Vec<bool>,
    /// The far states and those they lead to through states that end no
    /// token: where a walk that went far dies.
    beyond: Vec<bool>,
    depth: Vec<usize>,
    /// The start is come to once, with a byte to read: nothing leads
    /// back to it and it has no way.
    plain_start: bool,
    /// By place, the knot it is an arm of.
    knot_of: std::cell::RefCell<Vec<Option<usize>>>,
    /// The knot whose arm is being written.
    knot: std::cell::Cell<Option<usize>>,
    tables: std::cell::RefCell<Vec<(Vec<u8>, bool)>>,
    /// Whether any state is left to the tables, or to the last end kept.
    uses: std::cell::Cell<(bool, bool)>,
    /// Whether `site.ws()` was folded into state 0's first-byte dispatch.
    folded_ws: std::cell::Cell<bool>,
}

fn label(what: &str, state: usize) -> syn::Lifetime {
    syn::Lifetime::new(&format!("'__{what}{state}"), Span::call_site())
}

fn pattern(ranges: &[(u8, u8)]) -> TokenStream2 {
    let each = ranges.iter().map(|&(lo, hi)| if lo == hi { quote! { #lo } } else { quote! { #lo..=#hi } });
    quote! { #(#each)|* }
}

/// How a state's way is said in Rust.
#[derive(Clone, PartialEq)]
enum Pass {
    None,
    /// Every byte stays: to the end.
    All,
    /// All bytes stay but these and those below the second: `find_any_of`,
    /// said where the state is come to.
    Search(Vec<u8>, u8),
    /// The bytes of `lo..=hi` but the holes stay, and a few besides:
    /// `span_run_end`.
    Span { stays: [bool; 256], lo: u8, hi: u8, holes: Vec<u8> },
    /// One range: a byte a step, or `range_run_end`.
    Range { lo: u8, hi: u8 },
    /// A byte a step by a table.
    Table([bool; 256]),
}

/// A span has at most this many holes, and is of this many bytes or more:
/// a body, not a name.
const HOLES: usize = 4;
const SPAN: usize = 64;
/// Bytes a span near a token's start asks singly before it reads words.
const SPAN_HEAD: usize = 16;

/// `text`, of a lexer of text, is which states are inside a character.
/// A way is lowered once by [`Way::search`], which this matches as
/// Rust: the one lowering the JIT and the interpreter take as theirs.
fn pass_of(a: &Automaton, s: usize, text: Option<&[bool]>) -> Pass {
    let way = a.way(s);
    let search = way.as_ref().map(Way::search);
    // Text: a character past ASCII leads back to the state, by its row
    // or through states of its own, which the IR says.
    let passes_text = || text.is_some_and(|inside| a.passes_text(s, inside));
    match search {
        None => Pass::None,
        Some(Search::Every) => Pass::All,
        Some(Search::HighBit) => {
            if passes_text() {
                Pass::All
            } else {
                Pass::Table(std::array::from_fn(|b| b < 0x80))
            }
        }
        Some(Search::Range { lo, hi }) => Pass::Range { lo, hi },
        Some(Search::Needles { needles, n, below, high }) => {
            if high || passes_text() {
                Pass::Search(needles[..n].to_vec(), below)
            } else {
                Pass::Table(std::array::from_fn(|b| (below as usize..0x80).contains(&b) && !needles[..n].contains(&(b as u8))))
            }
        }
        Some(Search::Class(set)) => {
            let off: Vec<u8> = (0..0x80).filter(|b| !set.contains(*b)).collect();
            if off.len() <= NEEDLES && passes_text() {
                return if off.is_empty() { Pass::All } else { Pass::Search(off, 0) };
            }
            let stays: [bool; 256] = std::array::from_fn(|b| set.contains(b as u8));
            let ranges: Vec<(u8, u8)> = set.ranges().into_iter().filter(|(_, hi)| *hi < 0x80).collect();
            let mut best: Option<(u8, u8)> = None;
            for (at, (lo, _)) in ranges.iter().enumerate() {
                for (_, hi) in &ranges[at..] {
                    let holes = (*lo..=*hi).filter(|b| !set.contains(*b)).count();
                    if holes <= HOLES && (hi - lo) as usize + 1 >= SPAN && best.is_none_or(|(l, h)| hi - lo > h - l) {
                        best = Some((*lo, *hi));
                    }
                }
            }
            match best {
                Some((lo, hi)) => Pass::Span { stays, lo, hi, holes: (lo..=hi).filter(|b| !set.contains(*b)).collect() },
                None => Pass::Table(stays),
            }
        }
    }
}

fn exits_of(a: &Automaton, s: usize, pass: &Pass) -> Vec<(usize, Vec<(u8, u8)>)> {
    let row = a.row(s);
    let passed = |b: u8| match pass {
        Pass::None => false,
        Pass::All => true,
        Pass::Search(needles, below) => b >= *below && !needles.contains(&b),
        Pass::Span { stays, .. } | Pass::Table(stays) => stays[b as usize],
        Pass::Range { lo, hi } => (*lo..=*hi).contains(&b),
    };
    let mut exits: Vec<(usize, Vec<(u8, u8)>)> = Vec::new();
    for b in 0..=255u8 {
        let to = row[b as usize] as usize;
        if to == 0 || passed(b) {
            continue;
        }
        match exits.iter_mut().find(|(t, _)| *t == to) {
            Some((_, ranges)) => match ranges.last_mut() {
                Some((_, hi)) if *hi + 1 == b => *hi = b,
                _ => ranges.push((b, b)),
            },
            None => exits.push((to, vec![(b, b)])),
        }
    }
    exits
}

/// What was printed of an automaton, for `PARSO_DUMP`.
pub(crate) fn census(a: &Automaton, budget: usize) -> String {
    struct Nowhere(TokenStream2);
    impl Site for Nowhere {
        fn accept(&self, _: Kind) -> TokenStream2 {
            quote! {}
        }
        fn refuse(&self) -> TokenStream2 {
            quote! {}
        }
        fn resume(&self) -> TokenStream2 {
            quote! {}
        }
        fn runtime(&self) -> &TokenStream2 {
            &self.0
        }
    }
    let mut said = String::new();
    match print(a, &Nowhere(quote! {}), budget, Some(&mut said)) {
        Some(_) => said,
        None => "no code: the start ends a token".to_string(),
    }
}

/// The code of one token of `a` at `site`, or nothing where the start
/// ends a token, which no code is printed for.
pub(crate) fn token(a: &Automaton, site: &dyn Site, budget: usize) -> Option<TokenStream2> {
    token_ws(a, site, budget).map(|(code, _)| code)
}

/// Like [`token`], also returning whether `site.ws()` was folded into state 0's dispatch.
pub(crate) fn token_ws(a: &Automaton, site: &dyn Site, budget: usize) -> Option<(TokenStream2, bool)> {
    print(a, site, budget, None)
}

fn print(a: &Automaton, site: &dyn Site, budget: usize, census: Option<&mut String>) -> Option<(TokenStream2, bool)> {
    if a.accepts(a.start()).is_some() {
        return None;
    }
    let n = a.states();
    let inside = site.text().then(|| a.inside_a_character());
    let passes: Vec<Pass> = (0..n).map(|s| pass_of(a, s, inside.as_deref())).collect();
    let exits: Vec<_> = (0..n).map(|s| if s == 0 { Vec::new() } else { exits_of(a, s, &passes[s]) }).collect();
    let mut p = Printer {
        a,
        site,
        exits,
        passes,
        coded: vec![false; n],
        root: vec![false; n],
        after_an_end: vec![false; n],
        far: if site.learns().is_some() { a.far() } else { vec![false; n] },
        beyond: Vec::new(),
        depth: vec![usize::MAX; n],
        plain_start: false,
        knot_of: std::cell::RefCell::new(vec![None; n]),
        knot: Default::default(),
        tables: Default::default(),
        uses: Default::default(),
        folded_ws: Default::default(),
    };
    p.beyond = p.far.clone();
    let mut work: Vec<usize> = (0..n).filter(|s| p.far[*s]).collect();
    while let Some(s) = work.pop() {
        for &to in a.row(s) {
            let to = to as usize;
            if to != 0 && a.accepts(to).is_none() && !p.beyond[to] {
                p.beyond[to] = true;
                work.push(to);
            }
        }
    }
    let items = p.plan(budget);
    let code = p.print(&items);
    if let Some(census) = census {
        fn count(items: &[Item], of: &dyn Fn(&Item) -> bool) -> usize {
            items.iter().map(|item| of(item) as usize + if let Item::Loop(_, body) = item { count(body, of) } else { 0 }).sum()
        }
        let coded = p.coded.iter().filter(|coded| **coded).count();
        *census = format!(
            "{} states of {} as code, {} of them places in {} loops and {} knots; {} final, {} by the tables",
            coded,
            n - 1,
            p.root.iter().filter(|root| **root).count(),
            count(&items, &|item| matches!(item, Item::Loop(..))),
            count(&items, &|item| matches!(item, Item::Knot(..))),
            n - a.first_final(),
            a.first_final() - 1 - coded,
        );
    }
    Some((code, p.folded_ws.get()))
}

impl Printer<'_> {
    fn is_final(&self, s: usize) -> bool {
        s >= self.a.first_final()
    }

    /// Which states are code and which of them are places, and the
    /// places laid out.
    fn plan(&mut self, budget: usize) -> Vec<Item> {
        let (a, n) = (self.a, self.a.states());
        let start = a.start();
        // The states nearest the start, within the budget.
        let mut queue = std::collections::VecDeque::from([start]);
        (self.coded[start], self.depth[start]) = (true, 0);
        let mut count = 1;
        while let Some(s) = queue.pop_front() {
            for (t, _) in &self.exits[s] {
                if !self.is_final(*t) && !self.coded[*t] && count < budget {
                    (self.coded[*t], self.depth[*t]) = (true, self.depth[s] + 1);
                    count += 1;
                    queue.push_back(*t);
                }
            }
        }
        let mut preds = vec![0usize; n];
        for s in (1..n).filter(|s| self.coded[*s]) {
            for (t, _) in &self.exits[s] {
                preds[*t] += 1;
            }
        }
        self.plain_start = preds[start] == 0 && self.passes[start] == Pass::None;
        for s in 1..n {
            self.root[s] = self.coded[s] && (s == start || preds[s] > 1);
        }
        // A state some end comes before: what follows a state that ends
        // a token and leads on.
        let mut work: Vec<usize> = (1..n).filter(|s| self.coded[*s] && a.accepts(*s).is_some()).collect();
        while let Some(s) = work.pop() {
            for (t, _) in &self.exits[s] {
                if !self.after_an_end[*t] {
                    self.after_an_end[*t] = true;
                    work.push(*t);
                }
            }
        }
        // The places a place's code leads to, through the states written
        // inside it.
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
        for r in (1..n).filter(|s| self.root[*s]) {
            let mut inside = vec![r];
            while let Some(s) = inside.pop() {
                for (t, _) in &self.exits[s] {
                    if !self.coded[*t] {
                    } else if self.root[*t] {
                        if !succ[r].contains(t) {
                            succ[r].push(*t);
                        }
                    } else {
                        inside.push(*t);
                    }
                }
            }
        }
        let roots: Vec<usize> = (1..n).filter(|s| self.root[*s]).collect();
        self.layout(&succ, &roots, start, &mut Vec::new())
    }

    /// `nodes` in an order every jump but one to a loop's head goes
    /// forward in: the knots among them, each a loop of its one way in.
    fn layout(&self, succ: &[Vec<usize>], nodes: &[usize], entry: usize, heads: &mut Vec<usize>) -> Vec<Item> {
        let n = succ.len();
        let mut among = vec![false; n];
        nodes.iter().for_each(|s| among[*s] = true);
        let scope = heads.clone();
        let edges = |s: usize| succ[s].iter().copied().filter(|t| among[*t] && !scope.contains(t)).collect::<Vec<_>>();
        // Tarjan's, by a stack of its own: the knots, the last first.
        let (mut index, mut low, mut on) = (vec![usize::MAX; n], vec![0usize; n], vec![false; n]);
        let (mut stack, mut knots, mut next): (Vec<usize>, Vec<Vec<usize>>, usize) = (Vec::new(), Vec::new(), 0);
        for &from in std::iter::once(&entry).chain(nodes) {
            if index[from] != usize::MAX {
                continue;
            }
            let mut calls: Vec<(usize, Vec<usize>, usize)> = vec![(from, edges(from), 0)];
            (index[from], low[from], on[from]) = (next, next, true);
            next += 1;
            stack.push(from);
            while let Some((s, out, at)) = calls.last_mut() {
                let s = *s;
                if let Some(&t) = out.get(*at) {
                    *at += 1;
                    if index[t] == usize::MAX {
                        (index[t], low[t], on[t]) = (next, next, true);
                        next += 1;
                        stack.push(t);
                        calls.push((t, edges(t), 0));
                    } else if on[t] {
                        low[s] = low[s].min(index[t]);
                    }
                    continue;
                }
                calls.pop();
                if let Some((parent, _, _)) = calls.last() {
                    low[*parent] = low[*parent].min(low[s]);
                }
                if low[s] == index[s] {
                    let mut knot = Vec::new();
                    loop {
                        let t = stack.pop().expect("the state is on the stack");
                        on[t] = false;
                        knot.push(t);
                        if t == s {
                            break;
                        }
                    }
                    knots.push(knot);
                }
            }
        }
        let mut items = Vec::new();
        for knot in knots.into_iter().rev() {
            if knot.len() == 1 && !edges(knot[0]).contains(&knot[0]) {
                items.push(Item::State(knot[0]));
                continue;
            }
            let inside = |s: usize| knot.contains(&s);
            let ways_in: Vec<usize> = knot
                .iter()
                .copied()
                .filter(|t| *t == entry || (1..n).any(|s| !inside(s) && succ[s].contains(t)))
                .collect();
            let [head] = ways_in[..] else {
                let least = *knot.iter().min().expect("a knot has places");
                knot.iter().for_each(|s| self.knot_of.borrow_mut()[*s] = Some(least));
                items.push(Item::Knot(least, knot));
                continue;
            };
            heads.push(head);
            let body = self.layout(succ, &knot, head, heads);
            heads.pop();
            items.push(Item::Loop(head, body));
        }
        items
    }

    fn print(&self, items: &[Item]) -> TokenStream2 {
        // The start is come to here, and a search is said where a state
        // is come to.
        let (search, region) = (self.search(self.a.start(), false), self.region(items, &mut Vec::new()));
        let region = quote! { #search #region };
        let tables = self.tables.borrow();
        let tables = tables.iter().enumerate().map(|(at, (table, flags))| {
            let name = format_ident!("__T{}", at);
            if *flags {
                let table = table.iter().map(|b| *b != 0);
                quote! { const #name: [bool; 256] = [#(#table),*]; }
            } else {
                quote! { const #name: [u8; 256] = [#(#table),*]; }
            }
        });
        let (tabled, kept) = self.uses.get();
        let start = self.a.start();
        let learn = self.learn(None);
        let region = if tabled {
            let resumed = self.site.resume();
            quote! {
                let __from: usize = '__table: { #region };
                let (__resumed, __at) = #resumed;
                i = __at;
                if let ::core::option::Option::Some((__k, __e)) = __resumed {
                    __kind = __k as u8;
                    __end = __e;
                }
                #learn
            }
        } else {
            region
        };
        let last = if tabled || kept {
            let accept = self.site.accept(Kind::Any(quote! { __kind }));
            let refuse = self.site.refuse();
            quote! {
                if __end == start {
                    #refuse
                }
                i = __end;
                #accept
            }
        } else {
            quote! {}
        };
        quote! {
            #(#tables)*
            let mut __place: usize = #start;
            let mut __kind = 0u8;
            let mut __end = start;
            '__back: { #region }
            #last
        }
    }

    fn region(&self, items: &[Item], heads: &mut Vec<usize>) -> TokenStream2 {
        let mut code = self.item(&items[0], heads);
        for item in &items[1..] {
            let (place, next) = (label("s", item.head()), self.item(item, heads));
            code = quote! { #place: { #code } #next };
        }
        code
    }

    fn item(&self, item: &Item, heads: &mut Vec<usize>) -> TokenStream2 {
        match item {
            Item::State(s) => self.state(*s, heads),
            Item::Loop(head, body) => {
                heads.push(*head);
                let (again, body) = (label("l", *head), self.region(body, heads));
                heads.pop();
                quote! { #again: loop { #body } }
            }
            Item::Knot(least, places) => {
                self.knot.set(Some(*least));
                let arms = places.iter().map(|s| {
                    let state = self.state(*s, heads);
                    quote! { #s => { #state } }
                });
                let again = label("k", *least);
                let knot = quote! {
                    #again: loop {
                        match __place {
                            #(#arms)*
                            _ => ::core::unreachable!("the places are the macro's"),
                        }
                    }
                };
                self.knot.set(None);
                knot
            }
        }
    }

    /// A table of the code's, one for all that are the same.
    fn table(&self, table: Vec<u8>, flags: bool) -> proc_macro2::Ident {
        let mut tables = self.tables.borrow_mut();
        let at = tables.iter().position(|have| have.0 == table && have.1 == flags).unwrap_or_else(|| {
            tables.push((table, flags));
            tables.len() - 1
        });
        format_ident!("__T{}", at)
    }

    fn way(&self, s: usize) -> TokenStream2 {
        let runtime = self.site.runtime();
        match &self.passes[s] {
            // A search is said where the state is come to: see `search`.
            Pass::None | Pass::Search(..) => quote! {},
            Pass::All => quote! { i = bytes.len(); },
            Pass::Span { stays, lo, hi, holes } => {
                let table = self.table(stays.iter().map(|stays| *stays as u8).collect(), true);
                let head = if self.depth[s] >= 2 { 0usize } else { SPAN_HEAD };
                quote! { i = #runtime::scan::span_run_end::<#head>(bytes, i, &#table, #lo, #hi, &[#(#holes),*]); }
            }
            Pass::Table(stays) => {
                let table = self.table(stays.iter().map(|stays| *stays as u8).collect(), true);
                quote! {
                    while i < bytes.len() && #table[bytes[i] as usize] {
                        i += 1;
                    }
                }
            }
            Pass::Range { lo, hi } if *hi < 0x80 && self.depth[s] >= WORDS_FROM => {
                quote! { i = #runtime::scan::range_run_end::<4>(bytes, i, #lo, #hi); }
            }
            Pass::Range { lo, hi } => {
                let span = hi - lo;
                quote! {
                    while i < bytes.len() && bytes[i].wrapping_sub(#lo) <= #span {
                        i += 1;
                    }
                }
            }
        }
    }

    /// The search a string's body is passed by, said where the state is
    /// come to and not in it, so that it differs by where from: come
    /// back to, after an escape, the byte it is entered at is asked
    /// first, an escape being most often followed by another or by the
    /// end; come to first, it is not.
    fn search(&self, t: usize, back: bool) -> TokenStream2 {
        let Pass::Search(needles, below) = &self.passes[t] else { return quote! {} };
        let (runtime, head) = (self.site.runtime(), SEARCH_HEAD);
        let mut exits: Vec<TokenStream2> = needles.iter().map(|b| quote! { #b }).collect();
        let search = match below {
            0 => quote! { find_any_of::<#head>(bytes, i, &[#(#needles),*]) },
            _ => {
                exits.push(quote! { ..#below });
                quote! { find_any_of_below::<#head>(bytes, i, &[#(#needles),*], #below) }
            }
        };
        let search = quote! { i = #runtime::scan::#search; };
        if back {
            quote! {
                if !(i < bytes.len() && ::core::matches!(bytes[i], #(#exits)|*)) {
                    #search
                }
            }
        } else {
            search
        }
    }

    /// Whether the token a state ends is kept as it is passed: a state
    /// after it may end none.
    fn kept(&self, s: usize) -> bool {
        self.a.accepts(s).is_some() && self.exits[s].iter().any(|(t, _)| !self.is_final(*t) && self.a.accepts(*t).is_none())
    }

    /// What a walk that backed up far past the last end says it passed,
    /// where a state `s` past a far one, or any, `None`, is left: in the
    /// code of such a state's end and after the tables, and not where
    /// every token that is kept ends.
    fn learn(&self, s: Option<usize>) -> TokenStream2 {
        match self.site.learns() {
            Some(mode) if s.map_or(self.far.iter().any(|far| *far), |s| self.beyond[s]) => {
                let (runtime, failed) = (self.site.runtime(), self.site.failed());
                quote! {
                    if i - __end >= #runtime::ir::FAR_TAIL && __end != start {
                        IR.learn(#mode, #failed, bytes, start, __end);
                    }
                }
            }
            _ => quote! {},
        }
    }

    /// No byte leads on from `s`.
    fn die(&self, s: usize) -> TokenStream2 {
        match self.a.accepts(s) {
            Some(kind) => self.site.accept(Kind::Is(kind)),
            None if self.after_an_end[s] => {
                self.uses.set((self.uses.get().0, true));
                let learn = self.learn(Some(s));
                quote! { #learn break '__back; }
            }
            None => self.site.refuse(),
        }
    }

    fn state(&self, s: usize, heads: &[usize]) -> TokenStream2 {
        let way = self.way(s);
        let keep = self.kept(s).then(|| {
            let kind = self.a.accepts(s).expect("it ends a token") as u8;
            quote! {
                __kind = #kind;
                __end = i;
            }
        });
        let die = self.die(s);
        // Where a walk may go far, what is learnt is asked first: at a
        // place or a run, which every way round passes.
        let known = match self.site.learns() {
            Some(mode) if self.far[s] && self.after_an_end[s] && (self.root[s] || self.passes[s] != Pass::None) => {
                self.uses.set((self.uses.get().0, true));
                let failed = self.site.failed();
                quote! {
                    if #failed.knows(#mode, #s, i) {
                        break '__back;
                    }
                }
            }
            _ => quote! {},
        };
        let first = s == self.a.start() && self.plain_start;
        let some = |pattern: TokenStream2| if first { pattern } else { quote! { ::core::option::Option::Some(#pattern) } };
        let mut arms = Vec::new();
        if first
            && let Some(ws_bytes) = self.site.ws()
            && !ws_bytes.is_empty()
            && ws_bytes.iter().all(|&b| self.a.row(s)[b as usize] == 0)
        {
            let mut sorted: Vec<u8> = ws_bytes.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            let mut ws_ranges: Vec<(u8, u8)> = Vec::new();
            for b in sorted {
                match ws_ranges.last_mut() {
                    Some((_, hi)) if *hi + 1 == b => *hi = b,
                    _ => ws_ranges.push((b, b)),
                }
            }
            let ws_pat = pattern(&ws_ranges);
            let skip_ws = self.site.skip_ws();
            arms.push(quote! { #ws_pat => { #skip_ws } });
            self.folded_ws.set(true);
        }
        // The final states: an arm a class of kinds, by a table where
        // the kinds are many.
        let finals: Vec<(usize, &Vec<(u8, u8)>)> =
            self.exits[s].iter().filter(|(t, _)| self.is_final(*t)).map(|(t, ranges)| (self.a.accepts(*t).expect("a final state ends a token"), ranges)).collect();
        let mut classes: Vec<usize> = finals.iter().map(|(kind, _)| self.site.class(*kind)).collect();
        classes.sort_unstable();
        classes.dedup();
        for class in classes {
            let mut kinds: Vec<usize> = finals.iter().map(|(kind, _)| *kind).filter(|kind| self.site.class(*kind) == class).collect();
            kinds.sort_unstable();
            kinds.dedup();
            let of_kind = |kind: usize| finals.iter().filter(move |(k, _)| *k == kind).flat_map(|(_, ranges)| ranges.iter().copied());
            if kinds.len() >= FINALS_BY_TABLE {
                let mut table = vec![0u8; 256];
                let mut all = Vec::new();
                for kind in &kinds {
                    for (lo, hi) in of_kind(*kind) {
                        (lo..=hi).for_each(|b| table[b as usize] = *kind as u8);
                        all.push((lo, hi));
                    }
                }
                all.sort_unstable();
                let (table, pattern) = (self.table(table, false), pattern(&all));
                let accept = self.site.accept(Kind::In(quote! { #table[__b as usize] }, class));
                let pattern = some(quote! { __b @ (#pattern) });
                arms.push(quote! { #pattern => { i += 1; #accept } });
            } else {
                for kind in kinds {
                    let mut ranges: Vec<(u8, u8)> = of_kind(kind).collect();
                    ranges.sort_unstable();
                    let (pattern, accept) = (some(pattern(&ranges)), self.site.accept(Kind::Is(kind)));
                    arms.push(quote! { #pattern => { i += 1; #accept } });
                }
            }
        }
        for (t, ranges) in self.exits[s].iter().filter(|(t, _)| !self.is_final(*t)) {
            let (pattern, jump) = (some(pattern(ranges)), self.jump(*t, heads));
            arms.push(quote! { #pattern => { #jump } });
        }
        let byte = if first { quote! { bytes[i] } } else { quote! { bytes.get(i).copied() } };
        quote! {
            #known
            #way
            #keep
            match #byte {
                #(#arms)*
                _ => { #die }
            }
        }
    }

    /// The path from `t`, a state written inside another, through
    /// states that end no token and lead one way: the bytes of each
    /// step, and where the last leads.
    fn path(&self, mut t: usize) -> (Vec<Vec<(u8, u8)>>, usize) {
        let mut steps = Vec::new();
        while self.coded[t] && !self.root[t] && self.passes[t] == Pass::None && self.a.accepts(t).is_none() {
            let [(to, ranges)] = &self.exits[t][..] else { break };
            steps.push(ranges.clone());
            t = *to;
        }
        (steps, t)
    }

    /// The byte that leads to `t` is at `i`: past it, and on.
    fn jump(&self, t: usize, heads: &[usize]) -> TokenStream2 {
        if self.is_final(t) {
            let accept = self.site.accept(Kind::Is(self.a.accepts(t).expect("a final state ends a token")));
            return quote! { i += 1; #accept };
        }
        if !self.coded[t] {
            self.uses.set((true, self.uses.get().1));
            return quote! { i += 1; break '__table #t; };
        }
        if let Some(knot) = self.knot_of.borrow()[t] {
            // Gone round to, the state is come back to, as a loop's head.
            return if self.knot.get() == Some(knot) {
                let (again, search) = (label("k", knot), self.search(t, true));
                quote! { i += 1; #search __place = #t; continue #again; }
            } else {
                let (place, search) = (label("s", knot), self.search(t, false));
                quote! { i += 1; #search __place = #t; break #place; }
            };
        }
        if self.root[t] {
            return if heads.contains(&t) {
                let (again, search) = (label("l", t), self.search(t, true));
                quote! { i += 1; #search continue #again; }
            } else {
                let (place, search) = (label("s", t), self.search(t, false));
                quote! { i += 1; #search break #place; }
            };
        }
        let (path, to) = self.path(t);
        if path.len() < 2 {
            let (search, state) = (self.search(t, false), self.state(t, heads));
            return quote! { i += 1; #search #state };
        }
        // `i` is left at the path's last byte for the jump to pass.
        let (len, but_one, die, jump) = (path.len(), path.len() - 1, self.die(t), self.jump(to, heads));
        if path.iter().all(|step| matches!(step[..], [(lo, hi)] if lo == hi)) {
            let path = path.iter().map(|step| step[0].0);
            return quote! {
                i += 1;
                if bytes.get(i..i + #len) == ::core::option::Option::Some(&[#(#path),*][..]) {
                    i += #but_one;
                    #jump
                } else {
                    #die
                }
            };
        }
        // Bytes of sets: all read, and asked at once.
        let names: Vec<_> = (0..len).map(|at| format_ident!("__p{}", at)).collect();
        let asked = path.iter().zip(&names).map(|(step, name)| match step[..] {
            [(lo, hi)] if lo == hi => quote! { (#name == #lo) },
            [(lo, hi)] => {
                let span = hi - lo;
                quote! { (#name.wrapping_sub(#lo) <= #span) }
            }
            _ => {
                let table = self.table((0..=255u8).map(|b| step.iter().any(|(lo, hi)| (*lo..=*hi).contains(&b)) as u8).collect(), true);
                quote! { #table[#name as usize] }
            }
        });
        quote! {
            i += 1;
            match bytes.get(i..i + #len) {
                ::core::option::Option::Some(&[#(#names),*]) if #(#asked)&* => {
                    i += #but_one;
                    #jump
                }
                _ => { #die }
            }
        }
    }
}
