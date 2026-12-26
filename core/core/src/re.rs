//! Extended regular expressions over an arbitrary alphabet, with
//! intersection and complement, based on Brzozowski derivatives.
//!
//! The representation follows Owens, Reppy & Turon,
//! "Regular-expression derivatives re-examined" (JFP 2009):
//! smart constructors keep expressions in a canonical form
//! (flattened, sorted, deduplicated unions/intersections; flattened
//! concatenations; no double negation), which keeps the set of
//! derivatives of any expression finite — the property the lexer's
//! construction-time checks rely on.
//!
//! This mirrors the role of the `kleene` package in Askar Safin's `Lex.hs`.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use vstd::prelude::*;

verus! {

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DfaCertError {
    BadDimensions,
    BadDeadOrStart,
    TargetOutOfBounds,
}

pub(crate) open spec fn wf_dfa_tables(
    transitions: Seq<u32>,
    accepting: Seq<bool>,
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    start: u32,
) -> bool {
    let n = accepting.len();
    n >= 1
        && n_classes == (n_leaf_classes as int) + (if other_class_exists { 1int } else { 0int })
        && transitions.len() == n * n_classes
        && transitions.len() <= usize::MAX
        && (start as int) < n
        && !accepting[0]
        && (forall|c: int| 0 <= c < n_classes ==> transitions[c] == 0)
        && (forall|i: int| 0 <= i < transitions.len() ==> (transitions[i] as int) < n)
}

pub(crate) fn verify_dfa_tables(
    transitions: &[u32],
    accepting: &[bool],
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    start: u32,
) -> (res: Result<(), DfaCertError>)
    ensures
        res is Ok ==> wf_dfa_tables(
            transitions@,
            accepting@,
            n_leaf_classes,
            other_class_exists,
            n_classes,
            start,
        ),
    no_unwind
{
    let n = accepting.len();
    let expected_classes = (n_leaf_classes as usize).checked_add(if other_class_exists { 1 } else { 0 });
    match expected_classes {
        Some(ec) if ec == n_classes => {}
        _ => return Err(DfaCertError::BadDimensions),
    }
    if n == 0 {
        return Err(DfaCertError::BadDimensions);
    }
    match n.checked_mul(n_classes) {
        Some(len) if len == transitions.len() => {}
        _ => return Err(DfaCertError::BadDimensions),
    }
    if (start as usize) >= n || accepting[0] {
        return Err(DfaCertError::BadDeadOrStart);
    }
    proof {
        assert((n as int) * (n_classes as int) >= (n_classes as int)) by (nonlinear_arith)
            requires n >= 1, n_classes >= 0;
    }
    let mut c: usize = 0;
    while c < n_classes
        invariant
            0 <= c <= n_classes,
            transitions@.len() == n * n_classes,
            n_classes <= transitions@.len(),
            n >= 1,
            forall|j: int| 0 <= j < c ==> transitions@[j] == 0,
        decreases n_classes - c,
    {
        if transitions[c] != 0 {
            return Err(DfaCertError::BadDeadOrStart);
        }
        c += 1;
    }
    let mut i: usize = 0;
    while i < transitions.len()
        invariant
            0 <= i <= transitions@.len(),
            forall|j: int| 0 <= j < i ==> (transitions@[j] as int) < n,
        decreases transitions@.len() - i,
    {
        if (transitions[i] as usize) >= n {
            return Err(DfaCertError::TargetOutOfBounds);
        }
        i += 1;
    }
    Ok(())
}

/// Abstract Brzozowski derivative language semantics: a word `w` is matched by
/// `r` iff repeated derivation by each symbol of `w` yields a nullable regex.
pub(crate) open spec fn re_matches_spec<R, T>(
    nullable: spec_fn(R) -> bool,
    derive: spec_fn(R, T) -> R,
    r: R,
    word: Seq<T>,
) -> bool
    decreases word.len(),
{
    if word.len() == 0 {
        nullable(r)
    } else {
        re_matches_spec(nullable, derive, derive(r, word[0]), word.subrange(1, word.len() as int))
    }
}

/// Abstract DFA execution over an alphabet `T` partitioned into `n_classes`
/// equivalence classes via `class_of`.
pub(crate) open spec fn dfa_run_spec<T>(
    transitions: Seq<u32>,
    n_classes: usize,
    class_of: spec_fn(T) -> int,
    state: int,
    word: Seq<T>,
) -> int
    decreases word.len(),
{
    if word.len() == 0 {
        state
    } else {
        let next = transitions[state * (n_classes as int) + class_of(word[0])] as int;
        dfa_run_spec(transitions, n_classes, class_of, next, word.subrange(1, word.len() as int))
    }
}

/// Bisimulation certificate relating each DFA state `s` to its derivative `Re`
/// `cert_re[s]`, with equivalence-class partitioning `class_of` and
/// representatives `reps`.
pub(crate) open spec fn dfa_bisimulates_re<R, T>(
    nullable: spec_fn(R) -> bool,
    derive: spec_fn(R, T) -> R,
    class_of: spec_fn(T) -> int,
    reps: Seq<T>,
    transitions: Seq<u32>,
    accepting: Seq<bool>,
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    start: u32,
    cert_re: Seq<R>,
) -> bool {
    let n = accepting.len();
    wf_dfa_tables(transitions, accepting, n_leaf_classes, other_class_exists, n_classes, start)
        && cert_re.len() == n
        && reps.len() == n_classes
        && (forall|sym: T| 0 <= #[trigger] class_of(sym) < n_classes)
        && (forall|s: int| 0 <= s < n ==> accepting[s] == nullable(cert_re[s]))
        && (forall|s: int, sym: T| 0 <= s < n ==>
            #[trigger] derive(cert_re[s], sym) == derive(cert_re[s], reps[class_of(sym)]))
        && (forall|s: int, c: int| 0 <= s < n && 0 <= c < n_classes ==>
            cert_re[#[trigger] transitions[s * (n_classes as int) + c] as int]
                == derive(cert_re[s], reps[c]))
}

pub(crate) proof fn lemma_dfa_bisim_from_state<R, T>(
    nullable: spec_fn(R) -> bool,
    derive: spec_fn(R, T) -> R,
    class_of: spec_fn(T) -> int,
    reps: Seq<T>,
    transitions: Seq<u32>,
    accepting: Seq<bool>,
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    start: u32,
    cert_re: Seq<R>,
    s: int,
    word: Seq<T>,
)
    requires
        dfa_bisimulates_re(
            nullable,
            derive,
            class_of,
            reps,
            transitions,
            accepting,
            n_leaf_classes,
            other_class_exists,
            n_classes,
            start,
            cert_re,
        ),
        0 <= s < accepting.len(),
    ensures
        ({
            let end_s = dfa_run_spec(transitions, n_classes, class_of, s, word);
            0 <= end_s < accepting.len()
                && accepting[end_s] == re_matches_spec(nullable, derive, cert_re[s], word)
        }),
    decreases word.len(),
{
    if word.len() > 0 {
        let sym = word[0];
        let c = class_of(sym);
        assert(s * (n_classes as int) + c < accepting.len() * (n_classes as int)) by (nonlinear_arith)
            requires 0 <= s < accepting.len(), 0 <= c < n_classes;
        let next = transitions[s * (n_classes as int) + c] as int;
        assert(derive(cert_re[s], sym) == derive(cert_re[s], reps[c]));
        assert(cert_re[next] == derive(cert_re[s], reps[c]));
        lemma_dfa_bisim_from_state(
            nullable,
            derive,
            class_of,
            reps,
            transitions,
            accepting,
            n_leaf_classes,
            other_class_exists,
            n_classes,
            start,
            cert_re,
            next,
            word.subrange(1, word.len() as int),
        );
    }
}

/// Language equivalence: any compiled DFA satisfying the Brzozowski
/// bisimulation certificate recognizes the exact same language as `cert_re[start]`
/// over all words `word: Seq<T>`.
pub(crate) proof fn lemma_dfa_cert_language_equiv<R, T>(
    nullable: spec_fn(R) -> bool,
    derive: spec_fn(R, T) -> R,
    class_of: spec_fn(T) -> int,
    reps: Seq<T>,
    transitions: Seq<u32>,
    accepting: Seq<bool>,
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    start: u32,
    cert_re: Seq<R>,
    word: Seq<T>,
)
    requires
        dfa_bisimulates_re(
            nullable,
            derive,
            class_of,
            reps,
            transitions,
            accepting,
            n_leaf_classes,
            other_class_exists,
            n_classes,
            start,
            cert_re,
        ),
    ensures
        ({
            let end_s = dfa_run_spec(transitions, n_classes, class_of, start as int, word);
            0 <= end_s < accepting.len()
                && accepting[end_s] == re_matches_spec(nullable, derive, cert_re[start as int], word)
        }),
{
    lemma_dfa_bisim_from_state(
        nullable,
        derive,
        class_of,
        reps,
        transitions,
        accepting,
        n_leaf_classes,
        other_class_exists,
        n_classes,
        start,
        cert_re,
        start as int,
        word,
    );
}

} // verus!

/// The members of a character class, shared: a derivative keeps what
/// follows the symbol it reads, and a class of thousands of characters
/// kept by each of thousands of derivatives (one a character) is one
/// class, not thousands of copies. Two are compared by their members,
/// the same allocation at once.
#[derive(Debug, Hash)]
pub struct Class<T>(Arc<BTreeSet<T>>);

impl<T> Clone for Class<T> {
    fn clone(&self) -> Self {
        Class(Arc::clone(&self.0))
    }
}

impl<T> std::ops::Deref for Class<T> {
    type Target = BTreeSet<T>;
    fn deref(&self) -> &BTreeSet<T> {
        &self.0
    }
}

impl<T: Ord> Ord for Class<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        if Arc::ptr_eq(&self.0, &other.0) { std::cmp::Ordering::Equal } else { self.0.cmp(&other.0) }
    }
}

impl<T: PartialOrd> PartialOrd for Class<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        if Arc::ptr_eq(&self.0, &other.0) { Some(std::cmp::Ordering::Equal) } else { self.0.partial_cmp(&other.0) }
    }
}

impl<T: PartialEq> PartialEq for Class<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl<T: Eq> Eq for Class<T> {}

/// Every class of `res` with the same members as one before it made
/// that one, so that the checks compare it by its place in memory: the
/// derivatives of `[…] [same] [same]+` meet the same class at different
/// places in what they keep, and each meeting would read every member.
pub(crate) fn share_classes<'a, T: Ord + 'a>(res: impl IntoIterator<Item = &'a mut Re<T>>) {
    fn walk<T: Ord>(re: &mut Re<T>, seen: &mut BTreeSet<Class<T>>) {
        match re {
            Re::Set(class) | Re::SetNot(class) => match seen.get(class) {
                Some(first) => *class = first.clone(),
                None => {
                    seen.insert(class.clone());
                }
            },
            Re::Concat(parts) => parts.iter_mut().for_each(|part| walk(part, seen)),
            Re::Union(parts) | Re::Inter(parts) => {
                *parts = std::mem::take(parts).into_iter().map(|mut part| { walk(&mut part, seen); part }).collect();
            }
            Re::Star(inner) | Re::Complement(inner) => walk(inner, seen),
            Re::Empty | Re::Eps | Re::Sym(_) | Re::Any => {}
        }
    }
    let mut seen = BTreeSet::new();
    res.into_iter().for_each(|re| walk(re, &mut seen));
}

/// An extended regular expression over symbols of type `T`.
///
/// Compared to a plain regex it also has intersection (`Inter`) and
/// complement (`Complement`), which the reversible lexer needs for its
/// construction-time checks (disjointness, emptiness of intersections, …).
///
/// Build expressions with the smart constructors ([`Re::union`],
/// [`Re::inter`], [`Re::concat`], [`Re::complement`], [`Re::star`], …)
/// rather than the raw variants: they maintain the canonical form.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Re<T> {
    /// ∅ — the empty language.
    Empty,
    /// ε — the language containing only the empty string.
    Eps,
    /// A single symbol.
    Sym(T),
    /// Any single symbol (Σ¹). Uniform across the alphabet, so it stays
    /// compatible with the leaf-based equivalence checks.
    Any,
    /// Any single symbol from the set (a one-symbol class).
    Set(Class<T>),
    /// Any single symbol outside the set (Σ¹ ∖ S).
    SetNot(Class<T>),
    /// Concatenation of 2+ parts; flattened, contains no `Empty`/`Eps`.
    Concat(Vec<Re<T>>),
    /// Union of 2+ alternatives; flattened, sorted, deduplicated,
    /// contains no `Empty` and no universe (`¬∅`).
    Union(BTreeSet<Re<T>>),
    /// Intersection of 2+ parts; flattened, sorted, deduplicated,
    /// contains no `Empty` and no universe (`¬∅`).
    Inter(BTreeSet<Re<T>>),
    /// Complement. Never directly wraps another `Complement`.
    Complement(Box<Re<T>>),
    /// Kleene star. Never wraps `Eps` or `Empty`.
    Star(Box<Re<T>>),
}

impl<T: Clone + Ord> Re<T> {
    /// The universe `Σ*` — everything, i.e. `¬∅`.
    pub(crate) fn everything() -> Self {
        Re::Complement(Box::new(Re::Empty))
    }

    /// A single symbol.
    pub fn sym(t: T) -> Self {
        Re::Sym(t)
    }

    /// Any single symbol (Σ¹) — Haskell `kleene`'s `anyChar`.
    pub fn any() -> Self {
        Re::Any
    }

    /// Any single symbol from `items` (Σ¹ ∩ S): a character class.
    /// Empty `items` is ∅; a single item is [`Re::sym`].
    pub fn set(items: impl IntoIterator<Item = T>) -> Self {
        let set: BTreeSet<T> = items.into_iter().collect();
        match set.len() {
            0 => Re::Empty,
            1 => Re::Sym(set.into_iter().next().expect("len == 1")),
            _ => Re::Set(Class(Arc::new(set))),
        }
    }

    /// Any single symbol outside `items` (Σ¹ ∖ S): a negated character
    /// class — "any char except these". Empty `items` is [`Re::any`].
    ///
    /// The set's members are the expression's distinguishing symbols
    /// (its leaves): every other symbol behaves uniformly, so
    /// equivalence and automata construction stay sound.
    pub fn not_set(items: impl IntoIterator<Item = T>) -> Self {
        let set: BTreeSet<T> = items.into_iter().collect();
        if set.is_empty() {
            Re::Any
        } else {
            Re::SetNot(Class(Arc::new(set)))
        }
    }

    /// Concatenation of a sequence of symbols.
    pub fn string(items: impl IntoIterator<Item = T>) -> Self {
        let mut parts: Vec<Re<T>> = items.into_iter().map(Re::Sym).collect();
        match parts.len() {
            0 => Re::Eps,
            1 => parts.pop().expect("len == 1"),
            _ => Re::Concat(parts),
        }
    }

    /// Smart `|` — union of any number of expressions (ACId canonical).
    pub fn union_all(items: impl IntoIterator<Item = Re<T>>) -> Self {
        let mut set: BTreeSet<Re<T>> = BTreeSet::new();
        for item in items {
            match item {
                Re::Empty => {}
                Re::Union(parts) => set.extend(parts),
                Re::Complement(ref inner) if **inner == Re::Empty => {
                    return Self::everything();
                }
                other => {
                    set.insert(other);
                }
            }
        }
        match set.len() {
            0 => Re::Empty,
            1 => set.into_iter().next().expect("len == 1"),
            _ => Re::Union(set),
        }
    }

    /// Smart `&` — intersection of any number of expressions (ACId canonical).
    pub(crate) fn inter_all(items: impl IntoIterator<Item = Re<T>>) -> Self {
        let mut set: BTreeSet<Re<T>> = BTreeSet::new();
        for item in items {
            match item {
                Re::Empty => return Re::Empty,
                Re::Inter(parts) => set.extend(parts),
                Re::Complement(ref inner) if **inner == Re::Empty => {}
                other => {
                    set.insert(other);
                }
            }
        }
        match set.len() {
            0 => Self::everything(),
            1 => set.into_iter().next().expect("len == 1"),
            _ => Re::Inter(set),
        }
    }

    /// Smart concatenation: absorbs `Empty`/`Eps`, flattens nested `Concat`s.
    pub fn concat_all(items: impl IntoIterator<Item = Re<T>>) -> Self {
        let mut parts: Vec<Re<T>> = Vec::new();
        for item in items {
            match item {
                Re::Empty => return Re::Empty,
                Re::Eps => {}
                Re::Concat(items) => parts.extend(items),
                other => parts.push(other),
            }
        }
        match parts.len() {
            0 => Re::Eps,
            1 => parts.pop().expect("len == 1"),
            _ => Re::Concat(parts),
        }
    }

    /// Smart union of two expressions.
    pub fn union(self, other: Self) -> Self {
        Self::union_all([self, other])
    }

    /// Smart intersection of two expressions.
    pub fn inter(self, other: Self) -> Self {
        Self::inter_all([self, other])
    }

    /// Smart concatenation of two expressions.
    pub fn concat(self, other: Self) -> Self {
        Self::concat_all([self, other])
    }

    /// Smart complement: `¬¬r = r`; `¬∅` stays as the canonical universe.
    pub fn complement(self) -> Self {
        match self {
            Re::Complement(inner) => *inner,
            other => Re::Complement(Box::new(other)),
        }
    }

    /// Smart star: `∅* = ε* = ε`.
    pub fn star(self) -> Self {
        match self {
            Re::Empty | Re::Eps => Re::Eps,
            other => Re::Star(Box::new(other)),
        }
    }

    /// One or more: `r+ = r·r*`.
    pub fn plus(self) -> Self {
        self.clone().concat(self.star())
    }

    /// Zero or one: `r? = r | ε`.
    pub fn opt(self) -> Self {
        self.union(Re::Eps)
    }

    /// Bounded repetition, `r{lo..=hi}`: `lo` copies then `hi − lo`
    /// optionals. Pure lowering — the construction checks apply to the
    /// result unchanged. Panics outside `lo <= hi <= REPEAT_LIMIT`
    /// (a misuse caught at construction time; inside `lexer!` that is
    /// compile time).
    pub fn repeat(self, lo: usize, hi: usize) -> Self {
        assert!(lo <= hi, "repeat: lower bound {lo} exceeds upper {hi}");
        assert!(hi <= REPEAT_LIMIT, "repeat: {hi} exceeds REPEAT_LIMIT ({REPEAT_LIMIT})");
        let mut parts: Vec<Re<T>> = Vec::with_capacity(hi);
        for _ in 0..lo {
            parts.push(self.clone());
        }
        for _ in lo..hi {
            parts.push(self.clone().opt());
        }
        Re::concat_all(parts)
    }

    /// Does the expression match the empty string?
    pub fn nullable(&self) -> bool {
        match self {
            Re::Empty | Re::Sym(_) | Re::Any | Re::Set(_) | Re::SetNot(_) => false,
            Re::Eps | Re::Star(_) => true,
            Re::Concat(parts) => parts.iter().all(Re::nullable),
            Re::Union(parts) => parts.iter().any(Re::nullable),
            Re::Inter(parts) => parts.iter().all(Re::nullable),
            Re::Complement(inner) => !inner.nullable(),
        }
    }

    /// A bound on the length of the strings matched, `None` where it
    /// may be unbounded: a star, or a complement, taken as unbounded.
    pub fn longest(&self) -> Option<usize> {
        match self {
            Re::Empty | Re::Eps => Some(0),
            Re::Sym(_) | Re::Any | Re::Set(_) | Re::SetNot(_) => Some(1),
            Re::Concat(parts) => parts.iter().try_fold(0usize, |n, part| n.checked_add(part.longest()?)),
            Re::Union(parts) => parts.iter().try_fold(0, |n, part| Some(n.max(part.longest()?))),
            Re::Inter(parts) => parts.iter().filter_map(Re::longest).min(),
            Re::Complement(_) | Re::Star(_) => None,
        }
    }

    /// Brzozowski derivative with respect to `c`:
    /// the language of `derive(r, c)` is `{ w | c·w ∈ L(r) }`.
    pub fn derive(&self, c: &T) -> Self {
        match self {
            Re::Empty | Re::Eps => Re::Empty,
            Re::Sym(d) => {
                if d == c {
                    Re::Eps
                } else {
                    Re::Empty
                }
            }
            Re::Any => Re::Eps,
            Re::Set(set) => {
                if set.contains(c) {
                    Re::Eps
                } else {
                    Re::Empty
                }
            }
            Re::SetNot(set) => {
                if set.contains(c) {
                    Re::Empty
                } else {
                    Re::Eps
                }
            }
            Re::Concat(parts) => derive_concat(parts, c),
            Re::Union(parts) => Self::union_all(parts.iter().map(|p| p.derive(c))),
            Re::Inter(parts) => Self::inter_all(parts.iter().map(|p| p.derive(c))),
            Re::Complement(inner) => inner.derive(c).complement(),
            Re::Star(inner) => {
                spend(inner.nodes() / COPIED_PER_WORK);
                inner.derive(c).concat((**inner).clone().star())
            }
        }
    }

    /// How many nodes it is, a class one (its members are shared): what
    /// copying it copies.
    fn nodes(&self) -> u64 {
        match self {
            Re::Concat(parts) => 1 + parts.iter().map(Re::nodes).sum::<u64>(),
            Re::Union(parts) | Re::Inter(parts) => 1 + parts.iter().map(Re::nodes).sum::<u64>(),
            Re::Star(inner) | Re::Complement(inner) => 1 + inner.nodes(),
            _ => 1,
        }
    }

    /// How many nodes it is, a set a node for each eight members: what
    /// a walk that keeps it spends.
    fn weight(&self) -> u64 {
        match self {
            Re::Concat(parts) => 1 + parts.iter().map(Re::weight).sum::<u64>(),
            Re::Union(parts) | Re::Inter(parts) => 1 + parts.iter().map(Re::weight).sum::<u64>(),
            Re::Star(inner) | Re::Complement(inner) => 1 + inner.weight(),
            Re::Set(members) | Re::SetNot(members) => 1 + members.len() as u64 / 8,
            _ => 1,
        }
    }

    /// Does the expression match the *whole* input?
    pub fn matches(&self, input: impl IntoIterator<Item = T>) -> bool {
        let mut current = self.clone();
        for c in input {
            current = current.derive(&c);
            if current == Re::Empty {
                return false;
            }
            if !spend(1) {
                return true;
            }
        }
        current.nullable()
    }

    /// Length of the longest prefix of `input` matched by this expression,
    /// or `None` if no prefix (including the empty one) matches.
    pub fn longest_prefix(&self, input: &[T]) -> Option<usize> {
        let mut current = self.clone();
        if current == Re::Empty {
            return None;
        }
        let mut best = if current.nullable() { Some(0) } else { None };
        for (i, c) in input.iter().enumerate() {
            current = current.derive(c);
            if current == Re::Empty {
                break;
            }
            if current.nullable() {
                best = Some(i + 1);
            }
        }
        best
    }

    /// Are the languages of `self` and `other` equal?
    ///
    /// Explores the product of the two derivative automata breadth-first,
    /// looking for a string that distinguishes them (a state where
    /// nullability differs). Candidate distinguishing symbols are the
    /// `Sym` leaves of both expressions plus `fresh` — a symbol that is a
    /// leaf of neither. All non-leaf symbols are behaviorally
    /// interchangeable (derivatives never introduce new leaves), so one
    /// fresh symbol covers the rest of the alphabet.
    ///
    /// `fresh` should be a symbol outside the alphabets of both
    /// expressions whenever the real alphabet is larger than their leaves;
    /// `None` is correct only when the alphabet consists exactly of the
    /// leaves of both expressions.
    pub fn equivalent_over(&self, other: &Self, fresh: Option<&T>) -> bool {
        let mut candidates: BTreeSet<T> = leaves(self);
        candidates.extend(leaves(other));
        if let Some(f) = fresh {
            candidates.insert(f.clone());
        }

        let mut seen: BTreeSet<(Re<T>, Re<T>)> = BTreeSet::new();
        let mut queue: VecDeque<(Re<T>, Re<T>)> =
            VecDeque::from([(self.clone(), other.clone())]);
        while let Some((a, b)) = queue.pop_front() {
            if a.nullable() != b.nullable() {
                return false;
            }
            if !seen.insert((a.clone(), b.clone())) {
                continue;
            }
            if !spend(a.weight() + b.weight()) {
                return false;
            }
            for c in &candidates {
                let next = (a.derive(c), b.derive(c));
                if !seen.contains(&next) {
                    queue.push_back(next);
                }
            }
        }
        true
    }

    /// Is the language of this expression empty? (`L(self) = ∅`.)
    ///
    /// [`Re::equivalent_over`] with `∅`, over the derivatives of `self`
    /// alone: a nullable one is a word of the language.
    pub(crate) fn denotes_empty_language_over(&self, fresh: Option<&T>) -> bool {
        let mut candidates: BTreeSet<T> = leaves(self);
        candidates.extend(fresh.cloned());
        let mut seen: BTreeSet<Re<T>> = BTreeSet::new();
        let mut queue: VecDeque<Re<T>> = VecDeque::from([self.clone()]);
        while let Some(a) = queue.pop_front() {
            if a.nullable() {
                return false;
            }
            if a == Re::Empty || seen.contains(&a) {
                continue;
            }
            if !spend(a.weight()) {
                return false;
            }
            for c in &candidates {
                let next = a.derive(c);
                if !seen.contains(&next) {
                    queue.push_back(next);
                }
            }
            seen.insert(a);
        }
        true
    }

    /// The set of symbols occurring in this expression. Derivatives never
    /// introduce new symbols, so this set only shrinks as matching proceeds.
    pub(crate) fn leaves(&self) -> BTreeSet<T> {
        let mut out = BTreeSet::new();
        collect_leaves(self, &mut out);
        out
    }
}

/// What [`Re::bake`] writes a symbol as: a literal of it, a sequence
/// of them as one literal — the characters of a string for `char`, a
/// byte string for `u8` — and a class as one expression: one literal
/// for `char`, however many members, so a wide class is one token and
/// not a literal a member; `u8`'s members coalesced into ranges, a
/// class of at most 256 of them staying what a range or two says.
///
/// The bake seam: implemented here for `char` and `u8` alone.
#[doc(hidden)]
pub trait Baked: Clone + Ord {
    /// The symbol as a Rust literal.
    fn literal(&self) -> String;
    /// The symbols, in their order, as one expression whose items are
    /// them.
    fn sequence(parts: &[Self]) -> String;
    /// A class's members, as one expression whose items are them.
    fn members(members: &BTreeSet<Self>) -> String;
}

impl Baked for char {
    fn literal(&self) -> String {
        format!("{self:?}")
    }

    fn sequence(parts: &[char]) -> String {
        format!("{:?}.chars()", parts.iter().collect::<String>())
    }

    fn members(members: &BTreeSet<char>) -> String {
        Self::sequence(&members.iter().copied().collect::<Vec<_>>())
    }
}

impl Baked for u8 {
    fn literal(&self) -> String {
        format!("{self}")
    }

    fn sequence(parts: &[u8]) -> String {
        let mut text = String::from("b\"");
        for &byte in parts {
            match byte {
                b'"' => text.push_str("\\\""),
                b'\\' => text.push_str("\\\\"),
                0x20..=0x7E => text.push(byte as char),
                _ => text.push_str(&format!("\\x{byte:02X}")),
            }
        }
        text.push('"');
        format!("{text}.iter().copied()")
    }

    fn members(members: &BTreeSet<u8>) -> String {
        let mut ranges: Vec<(u8, u8)> = Vec::new();
        for &byte in members {
            match ranges.last_mut() {
                Some((_, hi)) if u16::from(*hi) + 1 == u16::from(byte) => *hi = byte,
                _ => ranges.push((byte, byte)),
            }
        }
        let ranges = ranges.iter().map(|(lo, hi)| format!("({lo}, {hi})")).collect::<Vec<_>>().join(", ");
        format!("[{ranges}].into_iter().flat_map(|(lo, hi): (u8, u8)| lo..=hi)")
    }
}

impl<T: Baked> Re<T> {
    /// The Rust of this expression as a value, `core` the path of this
    /// crate: what a macro writes of an expression it already built and
    /// checked, so that the reference lexer it emits is built of baked
    /// expressions and not of the constructors said again per shape. A
    /// class is one literal however many members it has, so a wide one
    /// is one token and not a literal a member; the value is this
    /// expression's, the structure as it is, nothing built again.
    pub fn bake(&self, core: &str) -> String {
        fn list<'a, T: Baked + 'a>(parts: impl Iterator<Item = &'a Re<T>>, what: &str, core: &str) -> String {
            format!("{core}::re::baked::{what}([{}])", parts.map(|part| part.bake(core)).collect::<Vec<_>>().join(", "))
        }
        match self {
            Re::Empty => format!("{core}::re::Re::Empty"),
            Re::Eps => format!("{core}::re::Re::Eps"),
            Re::Any => format!("{core}::re::Re::Any"),
            Re::Sym(t) => format!("{core}::re::Re::Sym({})", t.literal()),
            Re::Set(members) => format!("{core}::re::baked::set({})", T::members(members)),
            Re::SetNot(members) => format!("{core}::re::baked::not_set({})", T::members(members)),
            // A string of symbols is one literal, as the constructor
            // [`Re::string`] writes it.
            Re::Concat(parts) if parts.len() > 1 && parts.iter().all(|part| matches!(part, Re::Sym(_))) => {
                let symbols: Vec<T> = parts.iter().map(|part| match part { Re::Sym(t) => t.clone(), _ => unreachable!("the parts are symbols") }).collect();
                format!("{core}::re::Re::string({})", T::sequence(&symbols))
            }
            Re::Concat(parts) => list(parts.iter(), "concat", core),
            Re::Union(parts) => list(parts.iter(), "union", core),
            Re::Inter(parts) => list(parts.iter(), "inter", core),
            Re::Complement(inner) => format!("{core}::re::Re::Complement(::std::boxed::Box::new({}))", inner.bake(core)),
            Re::Star(inner) => format!("{core}::re::Re::Star(::std::boxed::Box::new({}))", inner.bake(core)),
        }
    }
}

/// The constructors [`Re::bake`] writes, the shapes a literal cannot
/// say: a class by its members, a concatenation, a union, an
/// intersection. Each builds the value as the expression baked already
/// was; nothing is checked or canonicalized again.
#[doc(hidden)]
pub mod baked {
    use super::*;
    use std::collections::BTreeSet;

    /// A class of these members.
    pub fn set<T: Clone + Ord>(members: impl IntoIterator<Item = T>) -> Re<T> {
        Re::Set(Class(Arc::new(members.into_iter().collect::<BTreeSet<T>>())))
    }

    /// The class of everything but these members.
    pub fn not_set<T: Clone + Ord>(members: impl IntoIterator<Item = T>) -> Re<T> {
        Re::SetNot(Class(Arc::new(members.into_iter().collect::<BTreeSet<T>>())))
    }

    /// Concatenation of the parts, as written.
    pub fn concat<T: Clone + Ord>(parts: impl IntoIterator<Item = Re<T>>) -> Re<T> {
        Re::Concat(parts.into_iter().collect())
    }

    /// Union of the parts, as written.
    pub fn union<T: Clone + Ord>(parts: impl IntoIterator<Item = Re<T>>) -> Re<T> {
        Re::Union(parts.into_iter().collect())
    }

    /// Intersection of the parts, as written.
    pub fn inter<T: Clone + Ord>(parts: impl IntoIterator<Item = Re<T>>) -> Re<T> {
        Re::Inter(parts.into_iter().collect())
    }
}

impl Re<char> {
    /// The one text the expression is, where it is a fixed literal: a
    /// character, or characters one after another.
    pub fn literal(&self) -> Option<Vec<char>> {
        match self {
            Re::Sym(c) => Some(vec![*c]),
            Re::Concat(parts) => parts.iter().map(|p| match p { Re::Sym(c) => Some(*c), _ => None }).collect(),
            _ => None,
        }
    }

    /// Are the languages of `self` and `other` equal (over all of `char`)?
    pub fn equivalent(&self, other: &Self) -> bool {
        let fresh = fresh_char(&leaves_of_both(self, other));
        self.equivalent_over(other, Some(&fresh))
    }

    /// Is the language of this expression empty (over all of `char`)?
    /// The crate's own tests ask it; construction checks go by
    /// `denotes_empty_language_over`.
    #[cfg(test)]
    pub fn denotes_empty_language(&self) -> bool {
        self.equivalent(&Re::Empty)
    }
    /// A shortest text of the language, `None` where it is empty or the
    /// walk is past its work: breadth first over the derivatives, the
    /// characters the expression names tried before one it does not, so
    /// a text an error shows is one the author wrote.
    pub fn shortest(&self) -> Option<String> {
        let leaves = leaves(self);
        let mut tried: Vec<char> = leaves.iter().copied().collect();
        tried.push(fresh_char(&leaves));
        // Each state reached, from which one and by what character.
        let mut reached: Vec<(Re<char>, usize, char)> = vec![(self.clone(), usize::MAX, '\0')];
        let mut seen: BTreeSet<Re<char>> = BTreeSet::from([self.clone()]);
        let mut next = 0;
        while let Some((state, ..)) = reached.get(next) {
            if state.nullable() {
                let mut text = Vec::new();
                let mut at = next;
                while reached[at].1 != usize::MAX {
                    text.push(reached[at].2);
                    at = reached[at].1;
                }
                return Some(text.into_iter().rev().collect());
            }
            if !spend(state.weight()) {
                return None;
            }
            let state = state.clone();
            for &c in &tried {
                let after = state.derive(&c);
                if after != Re::Empty && seen.insert(after.clone()) {
                    reached.push((after, next, c));
                }
            }
            next += 1;
        }
        None
    }

    /// Text matched without regard to ASCII case: each ASCII letter a
    /// class of its two cases, every other character itself (no folding
    /// past ASCII, `é` stays `é`, and none of one character to two).
    /// Pure structure on the existing nodes, so the construction checks
    /// apply to it unchanged.
    pub fn string_ci(items: impl IntoIterator<Item = char>) -> Self {
        Re::concat_all(items.into_iter().map(|c| match c.is_ascii_alphabetic() {
            true => Re::set([c.to_ascii_lowercase(), c.to_ascii_uppercase()]),
            false => Re::sym(c),
        }))
    }
}

/// Knows how to find a symbol outside a given finite set — needed to
/// decide language equivalence/emptiness and to compile `Dfa`s.
/// Returning `None` is correct when the alphabet consists exactly of
/// `used`.
pub trait Probe: Clone + Ord + fmt::Debug {
    fn fresh_not_in(used: &BTreeSet<Self>) -> Option<Self>;
}

impl Probe for char {
    fn fresh_not_in(used: &BTreeSet<Self>) -> Option<Self> {
        Some(fresh_char(used))
    }
}

impl Probe for u8 {
    fn fresh_not_in(used: &BTreeSet<Self>) -> Option<Self> {
        (0..=u8::MAX).find(|b| !used.contains(b))
    }
}

/// Deterministic automaton compiled from a [`Re`] — the derivative
/// closure memoized as a transition table.
///
/// The alphabet is partitioned into *classes*: every `Sym` leaf of the
/// expression gets its own class, and (when the alphabet is larger than
/// the leaf set) all remaining symbols share one class. This is sound
/// by the interchangeability lemma: derivatives never introduce new
/// leaves, so non-leaf symbols produce structurally identical
/// derivatives at every reachable state.
///
/// State `0` is always the dead state (the `∅` derivative); it is a
/// sink, so hot loops can break on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dfa<T> {
    /// Sorted by symbol; contiguous for cache-friendly binary search.
    class_of_leaf: Vec<(T, u32)>,
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    /// Flat table: `transitions[state * n_classes + class]`.
    transitions: Vec<u32>,
    accepting: Vec<bool>,
    start: u32,
}

/// Upper bound on compiled automaton size; pathological expressions
/// (intersection-heavy) can be exponential.
pub(crate) const DFA_STATE_LIMIT: usize = 1 << 16;

/// The nodes a derivative copies that are one unit of [`WORK_LIMIT`]:
/// the checks take a derivative for each symbol a token is told apart
/// by, each copying what follows it. At 16 the workspace descriptions
/// spend 133k of their 1M at most (the largest copies 1.7M nodes).
const COPIED_PER_WORK: u64 = 16;

/// Cap for [`Re::repeat`] bounds — construction-time misuse. The dsl's
/// budget of a description's counts refuses past it in its own words.
pub const REPEAT_LIMIT: usize = 1024;

thread_local! {
    /// What the derivative walks of construction checks may still do,
    /// [`bounded`]; past it they stop at once with an answer that refuses.
    static WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// The work the construction checks of one lexer may do, counted in
/// nodes of the derivatives they keep: the languages a description
/// writes can have automata exponential in its length, and a
/// description may come from anyone.
pub const WORK_LIMIT: u64 = 1 << 22;

/// Runs the checks `f` with [`WORK_LIMIT`] to do; `None` when it ran
/// out, whatever `f` said.
pub fn bounded<R>(f: impl FnOnce() -> R) -> Option<R> {
    bounded_by(WORK_LIMIT, f)
}

/// [`bounded`] with `limit` to do, or what an enclosing call has left
/// if that is less, and what is done here counted there as well: a
/// caller reading descriptions from anyone gives all it builds of one a
/// tighter limit.
pub fn bounded_by<R>(limit: u64, f: impl FnOnce() -> R) -> Option<R> {
    let before = WORK.get();
    let given = before.min(limit);
    WORK.set(given);
    let out = f();
    let left = WORK.replace(before.saturating_sub(given - WORK.get()));
    (left > 0).then_some(out)
}

/// Takes `n` from the work left; false once it is all done. The LR(1)
/// construction and the proof spend from the same, under
/// [`bounded_by`] where a grammar comes from anyone.
pub(crate) fn spend(n: u64) -> bool {
    WORK.with(|left| {
        left.set(left.get().saturating_sub(n));
        left.get() > 0
    })
}

/// [`Re::compile_dfa`] failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DfaCompileError {
    /// The derivative closure exceeded [`DFA_STATE_LIMIT`] states.
    LimitExceeded(usize),
}

impl fmt::Display for DfaCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DfaCompileError::LimitExceeded(limit) => {
                write!(f, "derivative closure exceeded {limit} states")
            }
        }
    }
}

impl std::error::Error for DfaCompileError {}

/// The state of `re`, a new one at the back of `pending` when it is
/// met for the first time; held once, as the key of `index`, while
/// pending only until its row is made.
fn intern<T: Ord + Clone>(
    re: Re<T>,
    pending: &mut VecDeque<Re<T>>,
    index: &mut BTreeMap<Re<T>, u32>,
) -> Result<u32, DfaCompileError> {
    // A state met again was made all the same: past the work, stop.
    if let Some(&i) = index.get(&re).filter(|_| spend(0)) {
        return Ok(i);
    }
    if index.len() >= DFA_STATE_LIMIT || !spend(re.weight()) {
        return Err(DfaCompileError::LimitExceeded(DFA_STATE_LIMIT));
    }
    let i = index.len() as u32;
    index.insert(re.clone(), i);
    pending.push_back(re);
    Ok(i)
}

impl<T: Probe> Re<T> {
    /// Eagerly compiles the derivative closure into a [`Dfa`]. All
    /// transitions are precomputed; matching afterwards is a table
    /// lookup per symbol, with no allocation.
    pub(crate) fn compile_dfa(&self) -> Result<Dfa<T>, DfaCompileError> {
        let leaves = self.leaves();
        let other = T::fresh_not_in(&leaves);
        let other_class_exists = other.is_some();
        let mut representatives: Vec<T> = leaves.into_iter().collect();
        let n_leaf_classes = representatives.len() as u32;
        if let Some(other) = other {
            representatives.push(other);
        }
        let n_classes = representatives.len();

        let mut index: BTreeMap<Re<T>, u32> = BTreeMap::new();
        let mut pending: VecDeque<Re<T>> = VecDeque::new();

        // State 0 is the dead state, by construction a sink.
        intern(Re::Empty, &mut pending, &mut index)?;
        let start = intern(self.clone(), &mut pending, &mut index)?;

        let mut transitions: Vec<u32> = Vec::new();
        let mut accepting: Vec<bool> = Vec::new();
        let mut cert_re: Vec<Re<T>> = Vec::new();
        // States are numbered as met and their rows made in that order.
        while let Some(state) = pending.pop_front() {
            accepting.push(state.nullable());
            for representative in &representatives {
                transitions.push(intern(state.derive(representative), &mut pending, &mut index)?);
            }
            cert_re.push(state);
        }

        verify_dfa_bisim_cert(
            self,
            &representatives,
            &transitions,
            &accepting,
            n_leaf_classes,
            other_class_exists,
            n_classes,
            start,
            &cert_re,
        )
        .map_err(|_| DfaCompileError::LimitExceeded(DFA_STATE_LIMIT))?;

        Ok(Dfa {
            class_of_leaf: self
                .leaves()
                .into_iter()
                .enumerate()
                .map(|(i, t)| (t, i as u32))
                .collect(),
            n_leaf_classes,
            other_class_exists,
            n_classes,
            transitions,
            accepting,
            start,
        })
    }
}

/// Concrete construction-time bisimulation certificate validator for `Re<T>::compile_dfa`.
/// Independently verifies table shape/bounds (via Verus-proved `verify_dfa_tables`),
/// dead/start `Re` bindings, `nullable()`, and every `(state, representative)` derivative
/// transition, removing `BTreeMap`/`pending` interning from the trust boundary.
fn verify_dfa_bisim_cert<T: Clone + Ord>(
    root: &Re<T>,
    representatives: &[T],
    transitions: &[u32],
    accepting: &[bool],
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    start: u32,
    cert_re: &[Re<T>],
) -> Result<(), DfaCertError> {
    verify_dfa_tables(transitions, accepting, n_leaf_classes, other_class_exists, n_classes, start)?;
    let n = accepting.len();
    if cert_re.len() != n || representatives.len() != n_classes {
        return Err(DfaCertError::BadDimensions);
    }
    if cert_re[0] != Re::Empty || cert_re[start as usize] != *root {
        return Err(DfaCertError::BadDeadOrStart);
    }
    for s in 0..n {
        if accepting[s] != cert_re[s].nullable() {
            return Err(DfaCertError::BadDeadOrStart);
        }
        let row = s * n_classes;
        for c in 0..n_classes {
            let target = transitions[row + c] as usize;
            if cert_re[target] != cert_re[s].derive(&representatives[c]) {
                return Err(DfaCertError::TargetOutOfBounds);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
impl<T: Clone + Ord> Dfa<T> {
    /// Number of symbol classes.
    fn class_count(&self) -> usize {
        self.n_classes
    }

    /// Does the automaton match the whole input?
    fn matches(&self, input: &[T]) -> bool {
        let mut state = self.start;
        for t in input {
            state = self.step_sym(state, t);
            if state == self.dead() {
                return false;
            }
        }
        self.is_accepting(state)
    }

    /// Length of the longest prefix of `input` matched, or `None`.
    fn longest_prefix(&self, input: &[T]) -> Option<usize> {
        let mut state = self.start;
        let mut best = if self.is_accepting(state) { Some(0) } else { None };
        for (i, t) in input.iter().enumerate() {
            state = self.step_sym(state, t);
            if state == self.dead() {
                break;
            }
            if self.is_accepting(state) {
                best = Some(i + 1);
            }
        }
        best
    }
}

impl<T: Clone + Ord> Dfa<T> {
    /// The start state.
    pub(crate) fn start(&self) -> u32 {
        self.start
    }

    /// The dead state (a sink); `0` by construction.
    pub(crate) fn dead(&self) -> u32 {
        0
    }

    /// Number of states in the compiled table.
    pub(crate) fn state_count(&self) -> usize {
        self.accepting.len()
    }

    fn class_of(&self, t: &T) -> Option<u32> {
        self.class_of_leaf
            .binary_search_by(|(k, _)| k.cmp(t))
            .ok()
            .map(|i| self.class_of_leaf[i].1)
            .or(if self.other_class_exists {
                Some(self.n_leaf_classes)
            } else {
                None
            })
    }

    /// One table lookup: transition from `state` on symbol `t`.
    /// Symbols outside the compiled alphabet go to the dead state.
    pub(crate) fn step_sym(&self, state: u32, t: &T) -> u32 {
        match self.class_of(t) {
            Some(class) => self.transitions[state as usize * self.n_classes + class as usize],
            None => self.dead(),
        }
    }

    /// Is `state` accepting (i.e. does the corresponding derivative
    /// match the empty string)?
    pub(crate) fn is_accepting(&self, state: u32) -> bool {
        self.accepting[state as usize]
    }

}

/// A token's language as an automaton, made once for the construction
/// checks that ask a question of it beside every other token: its
/// states, and which of them lead to an accepting one.
pub(crate) struct Lang<T> {
    dfa: Dfa<T>,
    live: Vec<bool>,
}

impl<T: Probe> Lang<T> {
    /// `None` past [`DFA_STATE_LIMIT`], the checks asked of the
    /// expression itself.
    pub(crate) fn of(re: &Re<T>) -> Option<Lang<T>> {
        let dfa = re.compile_dfa().ok()?;
        let (n, classes) = (dfa.state_count(), dfa.n_classes);
        let mut live = dfa.accepting.clone();
        let mut grew = true;
        while grew {
            grew = false;
            for s in 0..n {
                if !live[s] && dfa.transitions[s * classes..(s + 1) * classes].iter().any(|to| live[*to as usize]) {
                    (live[s], grew) = (true, true);
                }
            }
        }
        Some(Lang { dfa, live })
    }

    pub(crate) fn accepts(&self, state: u32) -> bool {
        self.dfa.is_accepting(state)
    }

    /// Whether a word is accepted from `state` past `t`.
    pub(crate) fn lives_past(&self, state: u32, t: &T) -> bool {
        self.live[self.dfa.step_sym(state, t) as usize]
    }

    /// Whether a word of one symbol or more is accepted from `state`.
    pub(crate) fn goes_on(&self, state: u32) -> bool {
        let wide = self.dfa.n_classes;
        self.dfa.transitions[state as usize * wide..(state as usize + 1) * wide].iter().any(|to| self.live[*to as usize])
    }

    /// Whether one string read by both from their starts leads to a pair
    /// of states `hit` is true of: the product of the two, its pairs
    /// that lead nowhere left out.
    pub(crate) fn meets(&self, other: &Lang<T>, hit: impl Fn(u32, u32) -> bool) -> bool {
        let mut alphabet: BTreeSet<T> = self.dfa.class_of_leaf.iter().chain(&other.dfa.class_of_leaf).map(|(t, _)| t.clone()).collect();
        if let Some(fresh) = T::fresh_not_in(&alphabet) {
            alphabet.insert(fresh);
        }
        let mut columns: Vec<(u32, u32)> = alphabet.iter().filter_map(|t| Some((self.dfa.class_of(t)?, other.dfa.class_of(t)?))).collect();
        columns.sort_unstable();
        columns.dedup();
        let (wide, other_wide) = (self.dfa.n_classes, other.dfa.n_classes);
        let start = (self.dfa.start, other.dfa.start);
        let mut seen = std::collections::HashSet::from([start]);
        let mut work = vec![start];
        while let Some((a, b)) = work.pop() {
            if hit(a, b) || !spend(1) {
                return true;
            }
            for &(x, y) in &columns {
                let next = (self.dfa.transitions[a as usize * wide + x as usize], other.dfa.transitions[b as usize * other_wide + y as usize]);
                if self.live[next.0 as usize] && other.live[next.1 as usize] && seen.insert(next) {
                    work.push(next);
                }
            }
        }
        false
    }
}

fn derive_concat<T: Clone + Ord>(parts: &[Re<T>], c: &T) -> Re<T> {
    // D(r1 r2 … rn) = D(r1)·r2…rn  ∪  δ(r1)·D(r2…rn)
    let (head, rest) = parts.split_first().expect("Concat has 2+ parts");
    // What follows is copied into the derivative: charged as made, for
    // the checks take one for each symbol a token is told apart by.
    spend(rest.iter().map(Re::nodes).sum::<u64>() / COPIED_PER_WORK);
    let left = Re::concat_all(
        std::iter::once(head.derive(c)).chain(rest.iter().cloned()),
    );
    if head.nullable() {
        match rest.len() {
            0 => unreachable!("Concat has 2+ parts"),
            1 => left.union(rest[0].derive(c)),
            _ => left.union(derive_concat(rest, c)),
        }
    } else {
        left
    }
}

/// All `Sym` leaves of an expression.
fn leaves<T: Clone + Ord>(r: &Re<T>) -> BTreeSet<T> {
    let mut out = BTreeSet::new();
    collect_leaves(r, &mut out);
    out
}

fn collect_leaves<T: Clone + Ord>(r: &Re<T>, out: &mut BTreeSet<T>) {
    match r {
        Re::Empty | Re::Eps | Re::Any => {}
        Re::Sym(t) => {
            out.insert(t.clone());
        }
        Re::Set(items) | Re::SetNot(items) => {
            out.extend(items.iter().cloned());
        }
        Re::Concat(parts) => {
            for p in parts {
                collect_leaves(p, out);
            }
        }
        Re::Union(parts) | Re::Inter(parts) => {
            for p in parts {
                collect_leaves(p, out);
            }
        }
        Re::Complement(inner) | Re::Star(inner) => collect_leaves(inner, out),
    }
}

fn leaves_of_both(a: &Re<char>, b: &Re<char>) -> BTreeSet<char> {
    let mut out = leaves(a);
    out.extend(leaves(b));
    out
}

/// Some `char` not in `used` — always exists: the leaves are finite and
/// `char` has 0x110000 values. Skips the surrogate range, where
/// `char::from_u32` returns `None`.
pub(crate) fn fresh_char(used: &BTreeSet<char>) -> char {
    let mut n = 0u32;
    loop {
        match char::from_u32(n) {
            Some(c) if !used.contains(&c) => return c,
            _ => n += 1,
        }
    }
}

impl fmt::Display for Re<char> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn child(f: &mut fmt::Formatter<'_>, r: &Re<char>) -> fmt::Result {
            match r {
                Re::Sym(c) => write!(f, "{c:?}"),
                simple @ (Re::Empty | Re::Eps | Re::Star(_) | Re::Set(_) | Re::SetNot(_)) => {
                    write!(f, "{simple}")
                }
                _ => write!(f, "({r})"),
            }
        }
        match self {
            Re::Empty => write!(f, "∅"),
            Re::Eps => write!(f, "ε"),
            Re::Any => write!(f, "."),
            Re::Sym(c) => write!(f, "{c:?}"),
            Re::Set(items) => {
                write!(f, "[")?;
                for (i, c) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{c:?}")?;
                }
                write!(f, "]")
            }
            Re::SetNot(items) => {
                write!(f, "[^")?;
                for (i, c) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{c:?}")?;
                }
                write!(f, "]")
            }
            Re::Concat(parts) => {
                let mut first = true;
                for p in parts {
                    if !first {
                        write!(f, "·")?;
                    }
                    first = false;
                    child(f, p)?;
                }
                Ok(())
            }
            Re::Union(parts) => {
                let mut first = true;
                for p in parts {
                    if !first {
                        write!(f, "|")?;
                    }
                    first = false;
                    child(f, p)?;
                }
                Ok(())
            }
            Re::Inter(parts) => {
                let mut first = true;
                for p in parts {
                    if !first {
                        write!(f, "&")?;
                    }
                    first = false;
                    child(f, p)?;
                }
                Ok(())
            }
            Re::Complement(inner) => {
                write!(f, "¬")?;
                child(f, inner)
            }
            Re::Star(inner) => {
                child(f, inner)?;
                write!(f, "*")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `bake` writes: the constructor each shape is said by, and
    /// a class one literal however many members — no member spelled
    /// apart, so a wide class is one token and not a literal a member.
    #[test]
    fn bake_says_the_expression() {
        let core = "parso_core";
        assert_eq!(Re::<char>::Empty.bake(core), "parso_core::re::Re::Empty");
        assert_eq!(Re::<char>::Eps.bake(core), "parso_core::re::Re::Eps");
        assert_eq!(Re::<char>::any().bake(core), "parso_core::re::Re::Any");
        assert_eq!(a().bake(core), "parso_core::re::Re::Sym('a')");
        // A string of symbols is one literal, as `Re::string` writes it,
        // a repeated symbol kept: "aa" is not "a".
        assert_eq!(Re::string("ab".chars()).bake(core), "parso_core::re::Re::string(\"ab\".chars())");
        assert_eq!(Re::string("aa".chars()).bake(core), "parso_core::re::Re::string(\"aa\".chars())");
        assert_eq!(
            Re::set(['a', 'b']).bake(core),
            "parso_core::re::baked::set(\"ab\".chars())"
        );
        assert_eq!(
            Re::not_set(['a']).bake(core),
            "parso_core::re::baked::not_set(\"a\".chars())"
        );
        assert_eq!(
            a().star().bake(core),
            "parso_core::re::Re::Star(::std::boxed::Box::new(parso_core::re::Re::Sym('a')))"
        );
        assert_eq!(
            a().complement().bake(core),
            "parso_core::re::Re::Complement(::std::boxed::Box::new(parso_core::re::Re::Sym('a')))"
        );
        assert_eq!(
            a().concat(b()).bake(core),
            "parso_core::re::Re::string(\"ab\".chars())"
        );
        // A concatenation of other shapes: the parts, one list.
        assert_eq!(
            Re::set(['a', 'b']).concat(b()).bake(core),
            "parso_core::re::baked::concat([parso_core::re::baked::set(\"ab\".chars()), parso_core::re::Re::Sym('b')])"
        );
        assert_eq!(
            a().union(b()).bake(core),
            "parso_core::re::baked::union([parso_core::re::Re::Sym('a'), parso_core::re::Re::Sym('b')])"
        );
        // Language subtraction, as the dsl lowers it.
        assert_eq!(
            Re::sym('a').inter(Re::string("ab".chars()).complement()).bake(core),
            "parso_core::re::baked::inter([parso_core::re::Re::Sym('a'), \
             parso_core::re::Re::Complement(::std::boxed::Box::new(parso_core::re::Re::string(\"ab\".chars())))])"
        );
        // Over bytes: a byte string, every byte it cannot spell escaped.
        assert_eq!(
            Re::<u8>::string(b"PK\x03".iter().copied()).bake(core),
            "parso_core::re::Re::string(b\"PK\\x03\".iter().copied())"
        );
        // Over bytes: a class's members coalesced into ranges, a text
        // one byte string.
        assert_eq!(
            Re::<u8>::set(0xA0..=0xA2).bake(core),
            "parso_core::re::baked::set([(160, 162)].into_iter().flat_map(|(lo, hi): (u8, u8)| lo..=hi))"
        );
        assert_eq!(
            Re::<u8>::not_set(0x00..=0x1F).bake(core),
            "parso_core::re::baked::not_set([(0, 31)].into_iter().flat_map(|(lo, hi): (u8, u8)| lo..=hi))"
        );
        // Ranges that meet are one, and ones apart stay apart.
        assert_eq!(
            Re::<u8>::set([1, 2, 3, 7]).bake(core),
            "parso_core::re::baked::set([(1, 3), (7, 7)].into_iter().flat_map(|(lo, hi): (u8, u8)| lo..=hi))"
        );
        // A wide class is one literal: every character past ASCII, the
        // parent's 1.1M literals one string.
        let wide = Re::not_set('\u{0}'..='\u{7F}');
        let baked = wide.bake(core);
        assert!(baked.starts_with("parso_core::re::baked::not_set(\""), "{baked}");
        assert!(baked.ends_with("\".chars())"), "{baked}");
        assert!(!baked.contains(", "), "{baked}");
    }

    /// Each ASCII letter in either case, and nothing else folded.
    #[test]
    fn string_ci_folds_ascii_only() {
        let re = Re::string_ci("let".chars());
        for text in ["let", "Let", "lEt", "LEt", "leT", "LeT", "lET", "LET"] {
            assert!(re.matches(text.chars()), "{text}");
        }
        for text in ["le", "lett", "lat", "l3t"] {
            assert!(!re.matches(text.chars()), "{text}");
        }
        let re = Re::string_ci("é-1".chars());
        assert!(re.matches("é-1".chars()) && !re.matches("É-1".chars()));
        assert_eq!(Re::string_ci("".chars()), Re::Eps);
    }

    fn a() -> Re<char> {
        Re::sym('a')
    }
    fn b() -> Re<char> {
        Re::sym('b')
    }

    #[test]
    fn matches_basics() {
        let ab = Re::string("ab".chars());
        assert!(ab.matches("ab".chars()));
        assert!(!ab.matches("a".chars()));
        assert!(!ab.matches("abc".chars()));
        assert!(!ab.matches(std::iter::empty()));
    }

    #[test]
    fn matches_star_and_plus() {
        let a_star = a().star();
        assert!(a_star.matches(std::iter::empty()));
        assert!(a_star.matches("aaaa".chars()));
        assert!(!a_star.matches("aab".chars()));
        let a_plus = a().plus();
        assert!(!a_plus.matches(std::iter::empty()));
        assert!(a_plus.matches("aa".chars()));
    }

    #[test]
    fn matches_union_inter_complement() {
        let a_or_b = a().union(b());
        assert!(a_or_b.matches("b".chars()));
        assert!(!a_or_b.matches("c".chars()));

        // (a|b) & (b|c) = b
        let both = a_or_b.inter(b().union(Re::sym('c')));
        assert!(both.matches("b".chars()));
        assert!(!both.matches("a".chars()));

        let everything = Re::everything();
        assert!(everything.matches(std::iter::empty()));
        assert!(everything.matches("xyz".chars()));
        assert!(a().complement().matches("b".chars()));
        assert!(!a().complement().matches("a".chars()));
    }

    #[test]
    fn equivalence_classics() {
        assert!(a().opt().equivalent(&a().union(Re::Eps)));
        assert!(a().star().star().equivalent(&a().star()));
        assert!(a().union(Re::Empty).equivalent(&a()));
        assert!(
            a().union(b())
                .inter(b().union(Re::sym('c')))
                .equivalent(&b())
        );
        // De Morgan
        let x = a().union(b()).complement();
        let y = a().complement().inter(b().complement());
        assert!(x.equivalent(&y));
        // Complement makes everything distinct from anything nontrivial
        assert!(!a().equivalent(&b()));
        assert!(!a().star().equivalent(&a().plus()));
    }

    #[test]
    fn equivalence_needs_fresh_symbol() {
        // a|b is not Σ* over char — only a non-leaf symbol can tell them apart.
        assert!(!a().union(b()).equivalent(&Re::everything()));
        assert!(!Re::everything().equivalent(&a().union(b())));
    }

    #[test]
    fn empty_language_detection() {
        assert!(a().inter(b()).denotes_empty_language());
        assert!(Re::Empty.denotes_empty_language());
        assert!(!a().star().denotes_empty_language());
        assert!(!Re::everything().denotes_empty_language());
    }

    #[test]
    fn longest_prefix_basics() {
        // Maximal munch: "abc" beats "ab" beats "a".
        let lang = Re::string("abc".chars())
            .union(Re::string("ab".chars()))
            .union(Re::string("a".chars()));
        let abcd: Vec<char> = "abcd".chars().collect();
        assert_eq!(lang.longest_prefix(&abcd), Some(3));
        assert_eq!(lang.longest_prefix(&['x', 'a']), None);
        assert_eq!(a().longest_prefix(&['a', 'a']), Some(1));
    }

    #[test]
    fn smart_constructors_canonicalize() {
        assert_eq!(a().union(Re::Empty), a());
        assert_eq!(Re::Empty.union(a()), a());
        assert_eq!(a().union(a()), a());
        assert_eq!(a().inter(Re::Empty), Re::Empty);
        assert_eq!(a().inter(Re::everything()), a());
        assert_eq!(a().concat(Re::Eps), a());
        assert_eq!(a().concat(Re::Empty), Re::Empty);
        assert_eq!(a().complement().complement(), a());
        assert_eq!(Re::<char>::Empty.star(), Re::Eps);
        // Flattening: (a|b)|c = a|(b|c) structurally.
        assert_eq!(
            a().union(b()).union(Re::sym('c')),
            a().union(b().union(Re::sym('c')))
        );
    }

    #[test]
    fn display_is_readable() {
        assert_eq!(Re::string("ab".chars()).to_string(), "'a'·'b'");
        assert_eq!(a().union(b()).to_string(), "'a'|'b'");
        assert_eq!(a().star().to_string(), "'a'*");
        assert_eq!(a().complement().to_string(), "¬'a'");
        assert_eq!(
            a().star().concat(b()).to_string(),
            "'a'*·'b'"
        );
    }

    #[test]
    fn dfa_parity_with_reference() {
        let cases: Vec<(Re<char>, Vec<&str>)> = vec![
            (Re::string("ab".chars()), vec!["ab", "a", "abc", "", "axb"]),
            (
                Re::string("abc".chars())
                    .union(Re::string("ab".chars()))
                    .union(a()),
                vec!["abcd", "ab", "a", "x"],
            ),
            (a().star(), vec!["", "aaa", "aab"]),
            (a().union(b()).plus(), vec!["abba", "abc", ""]),
            (Re::any().star(), vec!["", "xyz", "a"]),
            (a().star().concat(b()), vec!["aaab", "aaa", "b"]),
            (a().complement(), vec!["", "b", "a", "ba"]),
            (Re::set(['a', 'b']), vec!["a", "b", "c", "ab", ""]),
            (Re::not_set(['a', 'b']), vec!["a", "b", "c", "é", ""]),
            (
                Re::set(['a', 'b']).union(Re::not_set(['a', 'b', 'c'])),
                vec!["a", "c", "d", "é", ""],
            ),
        ];
        for (re, inputs) in cases {
            let dfa = re.compile_dfa().expect("compiles");
            for input in inputs {
                let chars: Vec<char> = input.chars().collect();
                assert_eq!(
                    dfa.matches(&chars),
                    re.matches(chars.iter().cloned()),
                    "{re} on {input:?}"
                );
                assert_eq!(
                    dfa.longest_prefix(&chars),
                    re.longest_prefix(&chars),
                    "{re} on {input:?}"
                );
            }
        }
    }

    #[test]
    fn dfa_classes_and_dead_state() {
        // A DFA over {a, b}: every other symbol falls into the shared
        // non-leaf class and behaves uniformly.
        let dfa = a().union(b()).compile_dfa().unwrap();
        assert_eq!(dfa.class_count(), 3); // 'a', 'b', other
        assert!(dfa.matches(&['a']));
        assert!(!dfa.matches(&['z'])); // 'z' is in the other class
        assert!(!dfa.matches(&['a', 'z']));

        // The dead state is a sink.
        let dead = dfa.dead();
        assert!(!dfa.is_accepting(dead));
        assert_eq!(dfa.step_sym(dead, &'a'), dead);
    }

    #[test]
    fn dfa_empty_language() {
        // Structurally dead: starts at the dead state itself.
        let dfa = Re::<char>::Empty.compile_dfa().unwrap();
        assert_eq!(dfa.start(), dfa.dead());
        assert_eq!(dfa.longest_prefix(&['a']), None);

        // Semantically empty (a ∩ b) interns as its own state, but all
        // its transitions are dead and it never accepts.
        let dfa = a().inter(b()).compile_dfa().unwrap();
        assert!(!dfa.is_accepting(dfa.start()));
        assert!(!dfa.matches(&['a']));
        assert_eq!(dfa.longest_prefix(&['a']), None);
    }

    #[test]
    fn set_and_not_set() {
        let ab = Re::set(['a', 'b']);
        assert!(ab.matches("a".chars()));
        assert!(ab.matches("b".chars()));
        assert!(!ab.matches("c".chars()));
        assert!(!ab.matches("ab".chars()));

        let not_ab = Re::not_set(['a', 'b']);
        assert!(not_ab.matches("é".chars()));
        assert!(!not_ab.matches("a".chars()));
        assert!(!not_ab.matches("ab".chars()));

        // Canonical constructors.
        assert_eq!(Re::set(['a']), Re::sym('a'));
        assert_eq!(Re::<char>::set(std::iter::empty()), Re::Empty);
        assert_eq!(Re::<char>::not_set(std::iter::empty()), Re::any());

        // Equivalences.
        assert!(ab.equivalent(&a().union(b())));
        assert!(
            Re::not_set(['a'])
                .inter(Re::not_set(['b']))
                .equivalent(&Re::not_set(['a', 'b']))
        );
        assert!(
            Re::set(['a', 'b'])
                .union(Re::not_set(['a', 'b']))
                .equivalent(&Re::any())
        );

        // Display.
        assert_eq!(Re::set(['a', 'b']).to_string(), "['a', 'b']");
        assert_eq!(Re::not_set(['a']).to_string(), "[^'a']");
    }

    #[test]
    fn repeat_lowers_to_the_right_language() {
        use super::*;
        let r = Re::sym('a');
        let hand = Re::sym('a')
            .clone()
            .concat(Re::sym('a').clone())
            .concat(Re::sym('a').clone().opt())
            .concat(Re::sym('a').clone().opt());
        assert!(Re::sym('a').repeat(2, 4).equivalent(&hand));
        for (text, ok) in [
            ("a", false),
            ("aa", true),
            ("aaa", true),
            ("aaaa", true),
            ("aaaaa", false),
        ] {
            assert_eq!(Re::sym('a').repeat(2, 4).matches(text.chars()), ok, "{text}");
        }
        // Closed bounds: exact copies.
        assert!(r.repeat(3, 3).equivalent(&Re::string("aaa".chars())));
    }




    #[test]
    #[should_panic(expected = "REPEAT_LIMIT")]
    fn repeat_past_the_limit_panics() {
        use super::*;
        Re::sym('a').repeat(0, 5000);
    }

}
