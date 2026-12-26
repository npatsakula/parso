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
    Set(BTreeSet<T>),
    /// Any single symbol outside the set (Σ¹ ∖ S).
    SetNot(BTreeSet<T>),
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
    pub fn everything() -> Self {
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
            _ => Re::Set(set),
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
            Re::SetNot(set)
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
    pub fn inter_all(items: impl IntoIterator<Item = Re<T>>) -> Self {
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

    /// Fixed-width length-prefixed repetition: `base`, then exactly
    /// `width` digits from `digit` (which must be a [`Re::Set`]),
    /// encoding `n` in base `|digit|`, then `n` copies of `body` —
    /// `#03xxx` under `counted('#', 0-9, 2, x)`. Lowers to the union
    /// over **all** `n < |digit|^width`; panics past
    /// `COUNTED_LIMIT` unions — a capped union would accept `#03x` but
    /// reject a longer count the field can still encode, which is a
    /// correctness lie, not a cap. (Variable-width length prefixes are
    /// context-sensitive and out of reach for any regex frontend by
    /// design; they belong to a consumer that reads the count and
    /// drives the loop itself.)
    pub fn counted(base: Self, digit: Self, width: usize, body: Self) -> Self {
        let digits: Vec<T> = match &digit {
            Re::Set(items) => items.iter().cloned().collect(),
            _ => panic!("counted: the digit argument must be Re::Set"),
        };
        let radix = digits.len();
        assert!(radix >= 2, "counted: the digit set needs at least two digits");
        let combos = radix.pow(width as u32);
        assert!(
            combos <= COUNTED_LIMIT,
            "counted: {radix}^{width} = {combos} exceeds COUNTED_LIMIT ({COUNTED_LIMIT})"
        );
        let mut arms: Vec<Re<T>> = Vec::with_capacity(combos);
        for n in 0..combos {
            // n in base `radix`, zero-padded to `width` digits.
            let mut word = vec![digits[0].clone(); width];
            let mut rest = n;
            for slot in word.iter_mut().rev() {
                *slot = digits[rest % radix].clone();
                rest /= radix;
            }
            let mut arm = Re::string(word);
            for _ in 0..n {
                arm = arm.concat(body.clone());
            }
            arms.push(arm);
        }
        base.concat(Re::union_all(arms))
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
            Re::Star(inner) => inner.derive(c).concat((**inner).clone().star()),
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
    pub fn denotes_empty_language_over(&self, fresh: Option<&T>) -> bool {
        self.equivalent_over(&Re::Empty, fresh)
    }

    /// The set of symbols occurring in this expression. Derivatives never
    /// introduce new symbols, so this set only shrinks as matching proceeds.
    pub fn leaves(&self) -> BTreeSet<T> {
        let mut out = BTreeSet::new();
        collect_leaves(self, &mut out);
        out
    }
}

impl Re<char> {
    /// Are the languages of `self` and `other` equal (over all of `char`)?
    pub fn equivalent(&self, other: &Self) -> bool {
        let fresh = fresh_char(&leaves_of_both(self, other));
        self.equivalent_over(other, Some(&fresh))
    }

    /// Is the language of this expression empty (over all of `char`)?
    pub fn denotes_empty_language(&self) -> bool {
        self.equivalent(&Re::Empty)
    }

    /// Case-insensitive ASCII string: each ASCII letter becomes the
    /// two-letter class, every other char stays exact (no multi-char
    /// case folding — `ß`, `ﬁ` and friends are not folded).
    pub fn string_ci(items: impl IntoIterator<Item = char>) -> Self {
        let parts: Vec<Re<char>> = items
            .into_iter()
            .map(|c| {
                if c.is_ascii_alphabetic() {
                    Re::set([c.to_ascii_lowercase(), c.to_ascii_uppercase()])
                } else {
                    Re::sym(c)
                }
            })
            .collect();
        Re::concat_all(parts)
    }
}

/// Knows how to find a symbol outside a given finite set — needed to
/// decide language equivalence/emptiness and to compile [`Dfa`]s.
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
pub struct Dfa<T> {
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
pub const DFA_STATE_LIMIT: usize = 1 << 16;

/// Cap for [`Re::repeat`] bounds — construction-time misuse.
pub const REPEAT_LIMIT: usize = 1024;

/// Cap for [`Re::counted`] unions — past this the unroll would not
/// compile in reasonable time or space for a token regex.
pub const COUNTED_LIMIT: usize = 4096;

/// [`Re::compile_dfa`] failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DfaCompileError {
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

fn intern<T: Ord + Clone>(
    re: &Re<T>,
    states: &mut Vec<Re<T>>,
    index: &mut BTreeMap<Re<T>, u32>,
) -> Result<u32, DfaCompileError> {
    if let Some(&i) = index.get(re) {
        return Ok(i);
    }
    if states.len() >= DFA_STATE_LIMIT {
        return Err(DfaCompileError::LimitExceeded(DFA_STATE_LIMIT));
    }
    let i = states.len() as u32;
    states.push(re.clone());
    index.insert(re.clone(), i);
    Ok(i)
}

impl<T: Probe> Re<T> {
    /// Eagerly compiles the derivative closure into a [`Dfa`]. All
    /// transitions are precomputed; matching afterwards is a table
    /// lookup per symbol, with no allocation.
    pub fn compile_dfa(&self) -> Result<Dfa<T>, DfaCompileError> {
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
        let mut states: Vec<Re<T>> = Vec::new();

        // State 0 is the dead state, by construction a sink.
        intern(&Re::Empty, &mut states, &mut index)?;
        let start = intern(self, &mut states, &mut index)?;

        let mut transitions: Vec<u32> = Vec::new();
        let mut accepting: Vec<bool> = Vec::new();
        let mut cursor = 0usize;
        while cursor < states.len() {
            let state = states[cursor].clone();
            accepting.push(state.nullable());
            for representative in &representatives {
                let next =
                    intern(&state.derive(representative), &mut states, &mut index)?;
                transitions.push(next);
            }
            cursor += 1;
        }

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

impl<T: Clone + Ord> Dfa<T> {
    /// The start state.
    pub fn start(&self) -> u32 {
        self.start
    }

    /// The dead state (a sink); `0` by construction.
    pub fn dead(&self) -> u32 {
        0
    }

    /// Number of states in the compiled table.
    pub fn state_count(&self) -> usize {
        self.accepting.len()
    }

    /// Number of symbol classes.
    pub fn class_count(&self) -> usize {
        self.n_classes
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
    pub fn step_sym(&self, state: u32, t: &T) -> u32 {
        match self.class_of(t) {
            Some(class) => self.transitions[state as usize * self.n_classes + class as usize],
            None => self.dead(),
        }
    }

    /// Is `state` accepting (i.e. does the corresponding derivative
    /// match the empty string)?
    pub fn is_accepting(&self, state: u32) -> bool {
        self.accepting[state as usize]
    }

    /// Does the automaton match the whole input?
    pub fn matches(&self, input: &[T]) -> bool {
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
    pub fn longest_prefix(&self, input: &[T]) -> Option<usize> {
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

/// The merged char-level automaton — the class-compressed analogue of
/// the byte-level merged automaton: states are tuples of per-token
/// [`Dfa`] states over a shared global class partition (the union of
/// every component's leaves plus the shared "other" class), so scanning
/// is one table lookup per symbol instead of one per token regex.
///
/// Accepting tags are unique because the token languages are pairwise
/// disjoint (lexer check 2). Adversarial token sets can blow the
/// product up; past the state cap the caller falls back to per-token
/// scanning.
#[derive(Debug)]
pub struct MergedDfa<T> {
    /// Sorted by symbol; contiguous for cache-friendly binary search.
    class_of_leaf: Vec<(T, u32)>,
    n_leaf_classes: u32,
    other_class_exists: bool,
    n_classes: usize,
    /// Flat table: `transitions[state * n_classes + global class]`.
    transitions: Vec<u32>,
    /// The unique accepting component per state, if any.
    accepting: Vec<Option<usize>>,
    start: u32,
}

/// Cap on the merged char automaton; past this the lexer falls back to
/// the per-token scan.
pub const MERGED_DFA_STATE_LIMIT: usize = 4096;

/// Builds the merged automaton over the per-token DFAs. Returns `None`
/// past the state cap or for an empty token set.
pub fn compile_merged_dfas<T: Probe>(dfas: &[Dfa<T>]) -> Option<MergedDfa<T>> {
    let n = dfas.len();
    if n == 0 {
        return None;
    }

    // The shared class partition: every component's leaves, plus the
    // "other" class when the alphabet exceeds them.
    let mut leaf_set: BTreeSet<T> = BTreeSet::new();
    for d in dfas {
        for (t, _) in &d.class_of_leaf {
            leaf_set.insert(t.clone());
        }
    }
    let other = T::fresh_not_in(&leaf_set);
    let other_class_exists = other.is_some();
    let mut representatives: Vec<T> = leaf_set.into_iter().collect();
    let n_leaf_classes = representatives.len() as u32;
    if let Some(other) = other {
        representatives.push(other);
    }
    let n_classes = representatives.len();

    // Per-component remap: global class → component class (or dead for
    // symbols outside that component's alphabet).
    let remaps: Vec<Vec<u32>> = dfas
        .iter()
        .map(|d| {
            representatives
                .iter()
                .map(|r| d.class_of(r).unwrap_or(u32::MAX))
                .collect()
        })
        .collect();

    let mut index: BTreeMap<Vec<u32>, u32> = BTreeMap::new();
    let mut states: Vec<Vec<u32>> = vec![vec![0u32; n]]; // state 0: sink
    index.insert(vec![0u32; n], 0);
    let start_tuple: Vec<u32> = dfas.iter().map(|d| d.start).collect();
    let start = match index.get(&start_tuple) {
        Some(&i) => i,
        None => {
            let i = states.len() as u32;
            states.push(start_tuple.clone());
            index.insert(start_tuple, i);
            i
        }
    };

    let mut transitions: Vec<u32> = Vec::new();
    let mut accepting: Vec<Option<usize>> = Vec::new();
    let mut next: Vec<u32> = Vec::with_capacity(n);
    let mut cursor = 0usize;
    while cursor < states.len() {
        if states.len() > MERGED_DFA_STATE_LIMIT {
            return None;
        }
        let tuple = states[cursor].clone();
        let mut tag = None;
        for (kind, d) in dfas.iter().enumerate() {
            let s = tuple[kind];
            if s != 0 && d.accepting[s as usize] {
                debug_assert!(tag.is_none(), "token languages overlap");
                tag = Some(kind);
            }
        }
        accepting.push(tag);
        for (class, rep) in representatives.iter().enumerate() {
            next.clear();
            let mut all_dead = true;
            for (kind, d) in dfas.iter().enumerate() {
                let mapped = remaps[kind][class];
                let s = if mapped == u32::MAX {
                    0
                } else {
                    d.transitions[tuple[kind] as usize * d.n_classes + mapped as usize]
                };
                if s != 0 {
                    all_dead = false;
                }
                next.push(s);
            }
            let id = if all_dead {
                0
            } else {
                match index.get(next.as_slice()).copied() {
                    Some(i) => i,
                    None => {
                        let i = states.len() as u32;
                        states.push(next.clone());
                        index.insert(next.clone(), i);
                        i
                    }
                }
            };
            let _ = rep;
            transitions.push(id);
        }
        cursor += 1;
    }

    Some(MergedDfa {
        class_of_leaf: leaf_set_from(&representatives, n_leaf_classes),
        n_leaf_classes,
        other_class_exists,
        n_classes,
        transitions,
        accepting,
        start,
    })
}

fn leaf_set_from<T: Clone>(representatives: &[T], n_leaf_classes: u32) -> Vec<(T, u32)> {
    representatives[..n_leaf_classes as usize]
        .iter()
        .enumerate()
        .map(|(i, t)| (t.clone(), i as u32))
        .collect()
}

impl<T: Clone + Ord> MergedDfa<T> {
    /// The start state.
    pub fn start(&self) -> u32 {
        self.start
    }

    /// The dead state (a sink); `0` by construction.
    pub fn dead(&self) -> u32 {
        0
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
    pub fn step_sym(&self, state: u32, t: &T) -> u32 {
        match self.class_of(t) {
            Some(class) => self.transitions[state as usize * self.n_classes + class as usize],
            None => self.dead(),
        }
    }

    /// The unique accepting token kind at `state`, if any.
    pub fn accepting_kind(&self, state: u32) -> Option<usize> {
        self.accepting[state as usize]
    }
}

fn derive_concat<T: Clone + Ord>(parts: &[Re<T>], c: &T) -> Re<T> {
    // D(r1 r2 … rn) = D(r1)·r2…rn  ∪  δ(r1)·D(r2…rn)
    let (head, rest) = parts.split_first().expect("Concat has 2+ parts");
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
    fn counted_is_the_exact_length_language() {
        use super::*;
        let digit = Re::set('0'..='9');
        let re = Re::counted(Re::sym('#'), digit, 2, Re::sym('x'));
        // Enumerate both directions up to the encoding bound.
        for n in 0..100usize {
            let text = format!("#{n:02}{}", "x".repeat(n));
            assert!(re.matches(text.chars()), "must accept {text:?}");
            let short = format!("#{n:02}{}", "x".repeat(n.saturating_sub(1)));
            if n > 0 {
                assert!(!re.matches(short.chars()), "must reject {short:?}");
            }
            let long = format!("#{n:02}{}", "x".repeat(n + 1));
            assert!(!re.matches(long.chars()), "must reject {long:?}");
        }
        // The zero count: `#00` with nothing after it.
        assert!(re.matches("#00".chars()));
        // Wrong prefix or width: rejected.
        assert!(!re.matches("00".chars()));
        assert!(!re.matches("#0x".chars()));
    }

    #[test]
    fn counted_and_repeat_survive_the_construction_checks() {
        use crate::lex::Lexer;
        let digit = Re::set('0'..='9');
        let hex = Re::counted(Re::sym('#'), digit, 1, Re::set(['a'..='f'].into_iter().flatten()));
        let lexer =
            Lexer::new(' ', Re::set([' ']), vec![hex]).expect("counted token passes the checks");
        let engine = lexer.compile_bytes().expect("byte tables compile");
        assert_eq!(
            engine
                .lex_str("#3abc")
                .unwrap()
                .iter()
                .map(|t| (t.kind, t.start, t.len))
                .collect::<Vec<_>>(),
            vec![(0, 0, 5)]
        );
        assert!(engine.lex_str("#3abcd").is_err(), "past the count: error");
    }

    #[test]
    fn string_ci_folds_ascii_only() {
        use super::*;
        let re = Re::string_ci("let".chars());
        for text in ["let", "Let", "lEt", "LEt", "leT", "LeT", "lET", "LET"] {
            assert!(re.matches(text.chars()), "{text}");
        }
        assert!(!re.matches("lett".chars()));
        assert!(!re.matches("le".chars()));
        // Non-ASCII stays exact: é has no single-char fold here.
        let re = Re::string_ci("é".chars());
        assert!(re.matches("é".chars()));
        assert!(!re.matches("É".chars()));
    }

    #[test]
    #[should_panic(expected = "REPEAT_LIMIT")]
    fn repeat_past_the_limit_panics() {
        use super::*;
        Re::sym('a').repeat(0, 5000);
    }

    #[test]
    #[should_panic(expected = "COUNTED_LIMIT")]
    fn counted_past_the_limit_panics() {
        use super::*;
        Re::counted(
            Re::sym('#'),
            Re::set('0'..='9'),
            5,
            Re::sym('x'),
        );
    }
}
