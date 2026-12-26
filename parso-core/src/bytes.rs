//! Byte-level fast lexer — the construction-time specialization of
//! [`crate::lex::Lexer`]`<char>`.
//!
//! Works for **any** token set, ASCII or not: each char-level automaton
//! is re-compiled over UTF-8 bytes. States carry a tiny UTF-8 decoder
//! (continuation bytes remaining + position in a trie of the non-ASCII
//! leaves' encodings); a completed sequence steps the char automaton at
//! its leaf — or at the shared "other" class when it diverged from
//! every leaf encoding. UTF-8 is prefix-free, so the trie is unambiguous,
//! and every byte is a single table lookup.
//!
//! Class lookup is a direct table index — no search — and single-symbol
//! ASCII whitespace becomes an 8-bytes-at-a-time SWAR skip.
//!
//! The per-token automata are additionally merged into **one** product
//! automaton: a state is a tuple of per-token states, so scanning is a
//! single table lookup per byte instead of one per token regex. Check 2
//! (pairwise disjoint token languages) guarantees at most one component
//! accepts at any length, so every state carries a single kind tag and
//! longest-match needs no arbitration. Adversarial token sets can blow
//! the product up exponentially; past a state cap the lexer falls back
//! to the per-token scan.
//!
//! Spans and error offsets are in **bytes** (that is what tokenizer
//! consumers usually want); equivalence with the char-level engine is
//! enforced by differential tests.

use std::collections::BTreeSet;
use std::collections::HashMap;

use crate::lex::ByteSet;
use crate::lex::Expected;
use crate::lex::LexError;
use crate::lex::Lexer;
use crate::lex::Spanned;
use crate::re::Dfa;
use crate::re::Re;

const LO: u64 = 0x0101_0101_0101_0101;
const HI: u64 = 0x8080_8080_8080_8080;

/// `true` if `v` contains a zero byte (Bit Twiddling Hacks, the same
/// identity `memchr` builds on).
fn has_zero_byte(v: u64) -> bool {
    v.wrapping_sub(LO) & !v & HI != 0
}

/// A DFA over bytes: row-major `[state][byte]` transition table,
/// `CONTINUE` for continuation bytes. State 0 is the dead sink.
#[derive(Clone, Debug)]
pub struct ByteDfa {
    pub transitions: Vec<u32>,
    pub accepting: Vec<bool>,
    pub start: u32,
}

impl ByteDfa {
    fn trans(&self, state: u32, byte: u8) -> u32 {
        self.transitions[state as usize * 256 + byte as usize]
    }

    fn is_accepting(&self, state: u32) -> bool {
        self.accepting[state as usize]
    }

    /// Longest byte-prefix match starting at `from`.
    fn longest_prefix_at(&self, bytes: &[u8], from: usize) -> Option<usize> {
        let mut state = self.start;
        let mut best = if self.is_accepting(state) { Some(0) } else { None };
        let mut i = from;
        while i < bytes.len() {
            state = self.trans(state, bytes[i]);
            if state == 0 {
                break;
            }
            i += 1;
            if self.is_accepting(state) {
                best = Some(i - from);
            }
        }
        best
    }
}

/// A trie over the UTF-8 encodings of the non-ASCII leaves. Byte
/// sequences that diverge from every leaf encoding fall into the shared
/// "other" class at sequence completion. UTF-8 is prefix-free, so at
/// most one leaf completes per node.
struct LeafTrie {
    /// `children[node][byte]`: child node, `None` for absent edges.
    children: Vec<Box<[Option<u32>; 256]>>,
    /// `Some(char)` where a node completes a leaf's encoding.
    leaf: Vec<Option<char>>,
}

/// Sentinel trie position: diverged from every leaf encoding.
const DIVERGED: u32 = u32::MAX;

impl LeafTrie {
    fn new(leaves: &BTreeSet<char>) -> LeafTrie {
        let mut trie = LeafTrie {
            children: vec![Box::new([None; 256])],
            leaf: vec![None],
        };
        for &c in leaves {
            if (c as u32) < 0x80 {
                continue; // ASCII leaves are handled by direct lookup
            }
            let mut buf = [0u8; 4];
            let encoded = c.encode_utf8(&mut buf).as_bytes();
            let mut node = 0u32;
            for &b in encoded {
                let next = match trie.children[node as usize][b as usize] {
                    Some(n) => n,
                    None => {
                        let n = trie.children.len() as u32;
                        trie.children.push(Box::new([None; 256]));
                        trie.leaf.push(None);
                        trie.children[node as usize][b as usize] = Some(n);
                        n
                    }
                };
                node = next;
            }
            trie.leaf[node as usize] = Some(c);
        }
        trie
    }

    fn child(&self, node: u32, byte: u8) -> u32 {
        if node == DIVERGED {
            DIVERGED
        } else {
            self.children[node as usize][byte as usize].unwrap_or(DIVERGED)
        }
    }
}

/// The byte automaton's state: a char-automaton state plus, mid
/// character, a UTF-8 decoder (continuations remaining and trie
/// position).
#[derive(Clone, PartialEq, Eq, Hash)]
struct ByteStateKey {
    cs: u32,
    pending: Option<Pending>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Pending {
    left: u8,
    node: u32,
}

fn byte_step(
    char_dfa: &Dfa<char>,
    trie: &LeafTrie,
    other_rep: char,
    key: &ByteStateKey,
    byte: u8,
) -> ByteStateKey {
    let dead = ByteStateKey {
        cs: 0,
        pending: None,
    };
    if key.cs == 0 {
        return dead; // the char automaton is already dead
    }
    match &key.pending {
        None => {
            if byte < 0x80 {
                let c = char::from_u32(byte as u32).expect("ASCII");
                let cs = char_dfa.step_sym(key.cs, &c);
                ByteStateKey { cs, pending: None }
            } else {
                let (left, node) = match byte {
                    0xC2..=0xDF => (1u8, trie.child(0, byte)),
                    0xE0..=0xEF => (2, trie.child(0, byte)),
                    0xF0..=0xF4 => (3, trie.child(0, byte)),
                    _ => return dead, // stray continuation or invalid lead
                };
                ByteStateKey {
                    cs: key.cs,
                    pending: Some(Pending { left, node }),
                }
            }
        }
        Some(p) => {
            if !(0x80..0xC0).contains(&byte) {
                return dead; // malformed UTF-8; unreachable on `&str`
            }
            let node = trie.child(p.node, byte);
            if p.left == 1 {
                // Sequence complete: the leaf char if the trie matched
                // it, otherwise the shared "other" class.
                let c = if node != DIVERGED {
                    trie.leaf[node as usize]
                } else {
                    None
                }
                .unwrap_or(other_rep);
                let cs = char_dfa.step_sym(key.cs, &c);
                ByteStateKey { cs, pending: None }
            } else {
                ByteStateKey {
                    cs: key.cs,
                    pending: Some(Pending {
                        left: p.left - 1,
                        node,
                    }),
                }
            }
        }
    }
}

/// Compiles a byte automaton from a `Re<u8>` automaton — the raw
/// alphabet (`Alphabet::Raw`): symbols ARE bytes, so the table is the
/// DFA verbatim and no UTF-8 decoder dimension exists. High bytes are
/// ordinary citizens here, which is the point (MessagePack's `0xC1`
/// separator, tag-disjoint dispatch).
fn compile_raw_dfa(dfa: &Dfa<u8>) -> ByteDfa {
    let n = dfa.state_count();
    let mut transitions = vec![0u32; n * 256];
    for st in 0..n {
        for b in 0..256usize {
            transitions[st * 256 + b] = dfa.step_sym(st as u32, &(b as u8));
        }
    }
    let accepting = (0..n).map(|s| dfa.is_accepting(s as u32)).collect();
    ByteDfa {
        transitions,
        accepting,
        start: dfa.start(),
    }
}

/// The raw-alphabet ws byte set (any bytes — `0xC1` is a legal
/// separator here, unlike the ASCII-only char-alphabet form).
fn raw_ws_bytes(ws: &Re<u8>) -> Option<Vec<u8>> {
    match ws {
        Re::Sym(b) => Some(vec![*b]),
        Re::Union(parts) => parts
            .iter()
            .map(|p| match p {
                Re::Sym(b) => Some(*b),
                _ => None,
            })
            .collect::<Option<Vec<_>>>(),
        Re::Set(items) => (!items.is_empty()).then(|| items.iter().copied().collect()),
        _ => None,
    }
}

/// Compiles a byte automaton from a char automaton: a BFS over
/// `(char state, decoder)` keys, transitions materialized as a direct
/// `[state][byte]` table. State 0 is the dead sink.
fn compile_byte_dfa(char_dfa: &Dfa<char>, leaves: &BTreeSet<char>) -> ByteDfa {
    let trie = LeafTrie::new(leaves);
    // Representative of the shared "other" class: a non-ASCII char that
    // is not a leaf (always exists — the alphabet is vast).
    let mut other_rep = '\u{80}';
    while leaves.contains(&other_rep) {
        other_rep = char::from_u32(other_rep as u32 + 1).expect("char space is vast");
    }

    let dead = ByteStateKey {
        cs: 0,
        pending: None,
    };
    let start = ByteStateKey {
        cs: char_dfa.start(),
        pending: None,
    };
    let mut index: HashMap<ByteStateKey, u32> = HashMap::new();
    let mut states: Vec<ByteStateKey> = Vec::new();
    let intern = |key: &ByteStateKey,
                  states: &mut Vec<ByteStateKey>,
                  index: &mut HashMap<ByteStateKey, u32>|
     -> u32 {
        if let Some(&i) = index.get(key) {
            return i;
        }
        let i = states.len() as u32;
        states.push(key.clone());
        index.insert(key.clone(), i);
        i
    };
    let dead_id = intern(&dead, &mut states, &mut index);
    debug_assert_eq!(dead_id, 0);
    let start_id = intern(&start, &mut states, &mut index);

    let mut transitions: Vec<u32> = Vec::new();
    let mut accepting: Vec<bool> = Vec::new();
    let mut cursor = 0usize;
    while cursor < states.len() {
        let key = states[cursor].clone();
        accepting.push(key.pending.is_none() && char_dfa.is_accepting(key.cs));
        for byte in 0..=u8::MAX {
            let next = byte_step(char_dfa, &trie, other_rep, &key, byte);
            let id = intern(&next, &mut states, &mut index);
            transitions.push(id);
        }
        cursor += 1;
    }

    ByteDfa {
        transitions,
        accepting,
        start: start_id,
    }
}

/// Cap on the merged product automaton; past this the lexer falls back
/// to the per-token scan (adversarial token sets are exponential).
const MERGED_STATE_LIMIT: usize = 4096;

/// The merged token automaton: states are reachable tuples of per-token
/// byte-DFA states, so scanning is one table lookup per byte. Each
/// state's accepting tag is the (unique) accepting component — unique
/// because the token languages are pairwise disjoint (lexer check 2).
/// Measured note: packing the accepting tag into the transition words
/// (freeing the `accepting` side load) was tried twice and rejected —
/// the mask lands on the load→state→address critical path (-11%), and
/// a fixed-array row reference with `first_chunk` costs far more
/// (-40%). The side table is small, L1-hot, and its load pipelines in
/// parallel; one unmodified load per byte is the shape that wins in
/// safe Rust.
#[derive(Clone, Debug)]
pub(crate) struct MergedByteDfa {
    pub(crate) transitions: Vec<u32>,
    pub(crate) accepting: Vec<Option<usize>>,
    /// Per state: run-skip metadata where the row qualifies.
    runs: Vec<Option<RunSkip>>,
    /// Whether any state qualified — the hot loop is chosen once per
    /// lexer, so run-free lexers pay nothing for the machinery.
    any_runs: bool,
    /// Run states are renumbered to form a suffix of the state ids, so
    /// the hot loop gates on `state >= first_run` — one register
    /// compare, no table load per byte.
    first_run: u32,
    pub(crate) start: u32,
}

/// A state whose row self-loops on a class large enough to scan with
/// SWAR chunks: at most 3 exact exit bytes, and bytes ≥ 0x80 behaving
/// uniformly (string bodies: everything but the close quote and the
/// escape mark continues).
///
/// The complementary shape — a state continuing only inside a compact
/// class, like a number's digit body — was measured and rejected:
/// engagement overhead beats the walk savings on the 1–2 digit runs
/// real documents are full of, and no compile-time signal separates
/// short-run from long-run grammars. Number extents belong to the
/// structural-index design, not to automaton run skipping.
///
/// What that measured was a run state's machinery engaged for a class. The
/// emitted walk (`fallback_code` in parso-macros) does the plain thing
/// for such a state and it is a gain: a step that leads a state to
/// itself goes on in a loop that looks each byte up in that one row,
/// no load waiting on the one before, a name's body at about a cycle a
/// byte where the walk is four. It costs a compare a step, so it is
/// emitted only for an automaton that has such a state. This engine's
/// own walk is as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunSkip {
    pub needles: [u8; 3],
    pub n: u8,
    pub high_exits: bool,
}

/// Detects a run state from the table row: exits among the low bytes
/// must fit 3 needles, and high bytes must exit uniformly (all or
/// none). Pure table reasoning — `trans(s, b) == s` for every skipped
/// byte, so skipping is sound by construction.
pub(crate) fn detect_run(
    transitions: &[u32],
    row_base: usize,
    s: u32,
) -> Option<RunSkip> {
    let mut needles = [0u8; 3];
    let mut n = 0usize;
    let mut high_stays = false;
    let mut high_exits = false;
    for b in 0..=u8::MAX {
        let exits = transitions[row_base + b as usize] != s;
        if b >= 0x80 {
            high_exits |= exits;
            high_stays |= !exits;
        } else if exits {
            if n == needles.len() {
                return None; // too many low exit bytes for SWAR needles
            }
            needles[n] = b;
            n += 1;
        }
    }
    if high_exits && high_stays {
        return None; // mixed high-byte behavior: not chunk-testable
    }
    Some(RunSkip {
        needles,
        n: n as u8,
        high_exits,
    })
}

/// The [`LexError`] for a maximal-munch attempt over the merged tables
/// that matched nothing: rescans from `from` (cold — this runs only
/// when lexing already failed), finds the last live state, and reports
/// the bytes that could have continued it toward a match plus the
/// killing byte. The single source of this computation: the runtime
/// engine and the emitted inline-tables fallback both call here, so
/// their errors are equal by construction.
///
/// The expected set is the live row filtered by acceptance-
/// reachability: a byte counts only when some continuation from it
/// completes a token. Without the filter the UTF-8 decoder dimension
/// keeps dead detours "alive" — after `tru` the raw row would claim
/// every lead byte `0xc2..=0xf4` continues, though no token starting
/// with those bytes exists.
pub fn stuck_error(
    transitions: &[u32],
    accepting: &[u32],
    start: u32,
    bytes: &[u8],
    from: usize,
) -> LexError {
    let mut state = start;
    let mut i = from;
    let productive = productive(transitions, &|s: u32| accepting[s as usize] != 0);
    while i < bytes.len() {
        let next = transitions[state as usize * 256 + bytes[i] as usize];
        // Stop at dead *or unproductive* transitions: a UTF-8 decoder
        // detour keeps dead walks "alive" for bytes (a lead byte whose
        // character kills every component), and reporting from inside
        // such a detour would blame the second byte of a character no
        // token could ever start.
        if !productive[next as usize] {
            break;
        }
        state = next;
        i += 1;
    }
    LexError {
        offset: from,
        expected: Expected::Bytes(productive_row(transitions, &productive, state)),
        found: bytes.get(i).copied(),
    }
}

/// For each state, whether an accepting one is reachable from it; the
/// sink is not. One pass over the table and a few more, where
/// [`reaches`] asked of every byte of a row is a search each: an error
/// is made once, and a read that is tried and refused makes many.
fn productive<F: Fn(u32) -> bool>(transitions: &[u32], is_accepting: &F) -> Vec<bool> {
    let states = transitions.len() / 256;
    let mut productive: Vec<bool> = (0..states).map(|s| s != 0 && is_accepting(s as u32)).collect();
    // A state's successors are mostly numbered after it: from the last back.
    loop {
        let mut grew = false;
        for state in (1..states).rev() {
            if !productive[state] && transitions[state * 256..(state + 1) * 256].iter().any(|&to| productive[to as usize]) {
                productive[state] = true;
                grew = true;
            }
        }
        if !grew {
            return productive;
        }
    }
}

/// The bytes of `state`'s row that lead to a productive state.
fn productive_row(transitions: &[u32], productive: &[bool], state: u32) -> ByteSet {
    let mut set = ByteSet::empty();
    let row = state as usize * 256;
    for b in 0..=255u8 {
        if productive[transitions[row + b as usize] as usize] {
            set = set.union(ByteSet::single(b));
        }
    }
    set
}

/// The live, productive transitions of one state's row as a byte set —
/// the expected-set contribution of standing at `state`. Shared by the
/// merged-tables walk and the per-token lockstep mirror.
fn live_row<F: Fn(u32) -> bool>(
    transitions: &[u32],
    is_accepting: &F,
    state: u32,
) -> ByteSet {
    productive_row(transitions, &productive(transitions, is_accepting), state)
}

/// Whether any accepting state is reachable from `from` by non-dead
/// transitions (live-row filtering; cold path). The tag accessor is
/// generic — the merged tables use `u32` kind+1 tags, single component
/// DFAs bool tags; the state count comes from the transition table's
/// width (states are row-major `[state][byte]`).
pub(crate) fn reaches<F: Fn(u32) -> bool>(
    transitions: &[u32],
    is_accepting: F,
    from: u32,
) -> bool {
    let n_states = transitions.len() / 256;
    if is_accepting(from) {
        return true;
    }
    let mut seen = vec![false; n_states];
    seen[from as usize] = true;
    let mut stack = vec![from];
    while let Some(s) = stack.pop() {
        let row = s as usize * 256;
        for b in 0..=255u8 {
            let next = transitions[row + b as usize];
            if next != 0 && !seen[next as usize] {
                if is_accepting(next) {
                    return true;
                }
                seen[next as usize] = true;
                stack.push(next);
            }
        }
    }
    false
}

/// The same reachability over one component DFA's bool tags.
fn dfa_reaches(dfa: &ByteDfa, from: u32) -> bool {
    reaches(&dfa.transitions, |s| dfa.accepting[s as usize], from)
}

/// The per-token-scan mirror of [`stuck_error`] for lexers whose merged
/// automaton blew the state cap: advance all components in lockstep
/// (the same semantics as `scan_tokens_at`) and stop where the last
/// one dies. The union of productive live component rows at the
/// stopping point is the merged automaton's row for the same walk.
fn stuck_error_tokens(tokens: &[ByteDfa], bytes: &[u8], from: usize) -> LexError {
    let mut states: Vec<u32> = tokens.iter().map(|d| d.start).collect();
    let mut i = from;
    loop {
        // Expected from the components still alive before this byte.
        let mut set = ByteSet::empty();
        for (dfa, &s) in tokens.iter().zip(&states) {
            if s == 0 {
                continue;
            }
            set = set.union(live_row(
                &dfa.transitions,
                &|st: u32| dfa.accepting[st as usize],
                s,
            ));
        }
        match bytes.get(i) {
            None => {
                return LexError {
                    offset: from,
                    expected: Expected::Bytes(set),
                    found: None,
                }
            }
            Some(&b) => {
                let mut any_alive = false;
                for (dfa, s) in tokens.iter().zip(&mut states) {
                    if *s != 0 {
                        *s = dfa.trans(*s, b);
                        any_alive |= *s != 0 && dfa_reaches(dfa, *s);
                    }
                }
                if !any_alive {
                    return LexError {
                        offset: from,
                        expected: Expected::Bytes(set),
                        found: Some(b),
                    };
                }
                i += 1;
            }
        }
    }
}

/// The byte lexer's failure constructor: merged tables when present,
/// per-token walk otherwise. Cold path — the accepting tags convert to
/// the shared `u32` format here.
fn stuck_error_lex(
    merged: &Option<MergedByteDfa>,
    tokens: &[ByteDfa],
    bytes: &[u8],
    from: usize,
) -> LexError {
    match merged {
        Some(m) => {
            let acc: Vec<u32> = m
                .accepting
                .iter()
                .map(|a| a.map_or(0, |k| k as u32 + 1))
                .collect();
            stuck_error(&m.transitions, &acc, m.start, bytes, from)
        }
        None => stuck_error_tokens(tokens, bytes, from),
    }
}

impl MergedByteDfa {
    fn scan_at(&self, bytes: &[u8], from: usize) -> Option<(usize, usize)> {
        self.scan_dead_live(bytes, from).1
    }

    /// The maximal-munch walk with **edge liveness**: `(live, best)`
    /// — `live` is true when the automaton was still alive at the
    /// slice edge (a longer token may exist beyond it), the resident
    /// loops' EOF answer being the `live` case with the slice as the
    /// whole input. The streaming tier (`scan_step`) reads the flag.
    fn scan_dead_live(
        &self,
        bytes: &[u8],
        from: usize,
    ) -> (bool, Option<(usize, usize)>) {
        if self.any_runs {
            self.scan_at_runs(bytes, from)
        } else {
            self.scan_at_plain(bytes, from)
        }
    }

    /// The tight loop for run-free lexers: one lookup per byte,
    /// nothing else.
    fn scan_at_plain(
        &self,
        bytes: &[u8],
        from: usize,
    ) -> (bool, Option<(usize, usize)>) {
        let mut state = self.start;
        let mut best: Option<(usize, usize)> = None; // (kind, byte len)
        let mut i = from;
        while i < bytes.len() {
            state = self.transitions[state as usize * 256 + bytes[i] as usize];
            if state == 0 {
                return (false, best);
            }
            i += 1;
            if let Some(kind) = self.accepting[state as usize] {
                best = Some((kind, i - from));
            }
        }
        (true, best)
    }

    /// The run-state loop: states with a large self-loop class skip
    /// chunks of bytes that contain no exit byte.
    fn scan_at_runs(
        &self,
        bytes: &[u8],
        from: usize,
    ) -> (bool, Option<(usize, usize)>) {
        let mut state = self.start;
        let mut best: Option<(usize, usize)> = None; // (kind, byte len)
        let mut i = from;
        while i < bytes.len() {
            // Run-state fast path. The gate is a register compare —
            // run states are a suffix of the ids. The form predicts the
            // run length: needles (open classes, string bodies) mean
            // long runs and go straight to SWAR chunks; ranges (closed
            // classes, digit/identifier bodies) mean short runs and
            // walk a branchless class test — no table load, no
            // serialized state→address chain, no chunk overhead.
            if state >= self.first_run {
                // Manual destructuring and inline tests — this is the
                // hot path; method calls measured 46% slower here.
                let RunSkip {
                    needles,
                    n,
                    high_exits,
                } = *self.runs[state as usize].as_ref().unwrap();
                let n = n as usize;
                let mut j = i;
                'chunks: while j + 8 <= bytes.len() {
                    let v = u64::from_le_bytes(bytes[j..j + 8].try_into().unwrap());
                    let mut exit = high_exits && (v & HI) != 0;
                    let mut k = 0;
                    while !exit && k < n {
                        exit |= has_zero_byte(v ^ (needles[k] as u64 * LO));
                        k += 1;
                    }
                    if exit {
                        break 'chunks;
                    }
                    j += 8;
                }
                while j < bytes.len() {
                    let b = bytes[j];
                    let mut exit = high_exits && b >= 0x80;
                    let mut k = 0;
                    while !exit && k < n {
                        exit |= b == needles[k];
                        k += 1;
                    }
                    if exit {
                        break;
                    }
                    j += 1;
                }
                // bytes[i..j) kept the automaton in `state`: an
                // accepting run state accepted at every position, so
                // the furthest one is the best.
                if let Some(kind) = self.accepting[state as usize] {
                    best = Some((kind, j - from));
                }
                if j >= bytes.len() {
                    return (true, best);
                }
                i = j;
                // Fall through: step the exit byte normally. The step
                // below is `scan_at_plain`'s loop body, spelled out —
                // extracting it measured 46 percent slower here (the
                // run-state comment above); the duplication is the
                // price of the fast path.
            }
            state = self.transitions[state as usize * 256 + bytes[i] as usize];
            if state == 0 {
                return (false, best);
            }
            i += 1;
            if let Some(kind) = self.accepting[state as usize] {
                best = Some((kind, i - from));
            }
        }
        (true, best)
    }
}

/// Product-BFS over the per-token byte automata. Returns `None` past
/// the state cap (caller falls back to the per-token scan) or for an
/// empty token set.
fn compile_merged(tokens: &[ByteDfa]) -> Option<MergedByteDfa> {
    let n = tokens.len();
    if n == 0 {
        return None;
    }
    let mut index: HashMap<Vec<u32>, u32> = HashMap::new();
    let intern = |tuple: &[u32],
                  states: &mut Vec<Vec<u32>>,
                  index: &mut HashMap<Vec<u32>, u32>|
     -> Option<u32> {
        if let Some(&i) = index.get(tuple) {
            return Some(i);
        }
        if states.len() >= MERGED_STATE_LIMIT {
            return None;
        }
        let i = states.len() as u32;
        states.push(tuple.to_vec());
        index.insert(tuple.to_vec(), i);
        Some(i)
    };

    // State 0: every component dead — the sink.
    let dead = vec![0u32; n];
    let mut states: Vec<Vec<u32>> = vec![dead];
    index.insert(vec![0u32; n], 0);
    let start_tuple: Vec<u32> = tokens.iter().map(|d| d.start).collect();
    let start = intern(&start_tuple, &mut states, &mut index)?;

    let mut transitions: Vec<u32> = Vec::new();
    let mut accepting: Vec<Option<usize>> = Vec::new();
    let mut runs: Vec<Option<RunSkip>> = Vec::new();
    let mut next: Vec<u32> = Vec::with_capacity(n);
    let mut cursor = 0usize;
    while cursor < states.len() {
        let tuple = states[cursor].clone();
        // Accepting tag: disjointness ⇒ at most one accepting component.
        let mut tag = None;
        for (kind, dfa) in tokens.iter().enumerate() {
            let s = tuple[kind];
            if s != 0 && dfa.is_accepting(s) {
                debug_assert!(tag.is_none(), "token languages overlap");
                tag = Some(kind);
            }
        }
        accepting.push(tag);
        // (runs are detected after the row is materialized, below)
        runs.push(None);
        for byte in 0..=u8::MAX {
            next.clear();
            let mut all_dead = true;
            for (kind, dfa) in tokens.iter().enumerate() {
                let s = dfa.trans(tuple[kind], byte);
                if s != 0 {
                    all_dead = false;
                }
                next.push(s);
            }
            let id = if all_dead {
                0
            } else {
                intern(next.as_slice(), &mut states, &mut index)?
            };
            transitions.push(id);
        }
        cursor += 1;
    }

    // Second pass: run-state detection over the materialized rows.
    let n_states = transitions.len() / 256;
    let mut any_runs = false;
    for s in 0..n_states {
        // State 0 is the dead sink: scanning never visits it, and it
        // would vacuously qualify (self-loop on everything).
        runs[s] = if s == 0 {
            None
        } else {
            detect_run(&transitions, s * 256, s as u32)
        };
        any_runs |= runs[s].is_some();
    }

    // Third pass: renumber so the run states form a suffix (the dead
    // sink stays 0 — the scan loops test `state == 0`). The hot loop
    // then detects a run state with one register compare instead of a
    // metadata load per byte.
    let n_runs = runs.iter().filter(|r| r.is_some()).count();
    let first_run = (n_states - n_runs) as u32;
    let mut new_id = vec![0u32; n_states];
    let mut plain = 1u32;
    let mut run = first_run;
    for s in 0..n_states {
        if s == 0 {
            continue;
        }
        if runs[s].is_some() {
            new_id[s] = run;
            run += 1;
        } else {
            new_id[s] = plain;
            plain += 1;
        }
    }
    let mut remapped = vec![0u32; transitions.len()];
    let mut new_runs: Vec<Option<RunSkip>> = vec![None; n_states];
    let mut new_accepting: Vec<Option<usize>> = vec![None; n_states];
    for s in 0..n_states {
        let dst = new_id[s] as usize;
        new_runs[dst] = runs[s];
        new_accepting[dst] = accepting[s];
        for b in 0..256 {
            remapped[dst * 256 + b] = new_id[transitions[s * 256 + b] as usize];
        }
    }

    Some(MergedByteDfa {
        transitions: remapped,
        accepting: new_accepting,
        runs: new_runs,
        any_runs,
        first_run,
        start: new_id[start as usize],
    })
}

/// If the whitespace is structurally a union of single ASCII symbols,
/// whitespace skipping is a run skip over that byte set.
fn single_char_ws(ws: &Re<char>) -> Option<Vec<u8>> {
    let single = |r: &Re<char>| match r {
        Re::Sym(c) if (*c as u32) < 0x80 => Some(*c as u8),
        _ => None,
    };
    match ws {
        Re::Sym(c) if (*c as u32) < 0x80 => Some(vec![*c as u8]),
        Re::Union(parts) => parts
            .iter()
            .map(single)
            .collect::<Option<Vec<u8>>>(),
        Re::Set(items) => {
            let bytes: Option<Vec<u8>> = items
                .iter()
                .map(|c| ((*c as u32) < 0x80).then_some(*c as u8))
                .collect();
            bytes.filter(|b| !b.is_empty())
        }
        _ => None,
    }
}

/// Whitespace-run skipper. For a single whitespace byte, whole 8-byte
/// chunks are compared against its broadcast (exact, safe SWAR);
/// otherwise a byte-wise loop over the (small) set.
fn skip_ws_run(bytes: &[u8], mut pos: usize, ws: &[u8]) -> usize {
    let len = bytes.len();
    if let [only] = ws {
        let needle = *only as u64 * LO;
        let mut chunk = [0u8; 8];
        while pos + 8 <= len {
            chunk.copy_from_slice(&bytes[pos..pos + 8]);
            if u64::from_le_bytes(chunk) != needle {
                break;
            }
            pos += 8;
        }
    }
    while pos < len && ws.contains(&bytes[pos]) {
        pos += 1;
    }
    pos
}

/// A read-only view of the merged automaton's tables, for
/// compile-time emission (`lexer!` inlines these as consts).
#[derive(Debug, Clone)]
pub struct MergedAutomatonData {
    /// Flat `[state][byte]` transition table; state 0 is the sink.
    pub transitions: Vec<u32>,
    /// Per state: `Some(kind)` when accepting.
    pub accepting: Vec<Option<usize>>,
    /// Per state: run-skip metadata where the row qualifies. A run
    /// state's self-loop class is skipped with SWAR chunks — needles
    /// when the exits are few (string bodies), ranges when the
    /// continues are few (digit/identifier bodies).
    pub runs: Vec<Option<RunSkip>>,
    pub any_runs: bool,
    /// Run states are a suffix of the state ids: the hot loop gates on
    /// `state >= first_run`, one register compare.
    pub first_run: u32,
    pub start: u32,
}

/// One streaming step over a caller-owned chunk (docs/streaming.md):
/// pure offsets, no borrowing — the event layer above adds per-call
/// borrows with the lifetime in its signature. `kind` is the token
/// index (`usize` — the runtime tier serves grammars beyond the
/// structural gate's 254-token cap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// One maximal-munch token; positions are stream-absolute.
    Token { kind: usize, start: u64, end: u64 },
    /// A token was still live at the chunk edge: keep the bytes from
    /// `carry_from`, obtain more, call again.
    NeedInput { carry_from: u64 },
    /// Everything consumed (final chunks only).
    Done,
    /// No token starts here — the resident engine's error, with a
    /// stream-absolute offset.
    Stuck(LexError),
}

/// A byte-level fast lexer compiled from a [`Lexer<char>`]; see the
/// [module](self) docs for the construction. Construct via
/// [`Lexer::compile_bytes`].
pub struct ByteLexer {
    /// Fast path: whitespace is a run over this byte set.
    pub(crate) ws_bytes: Option<Vec<u8>>,
    /// General path: whitespace as a byte DFA.
    pub(crate) ws: ByteDfa,
    pub(crate) tokens: Vec<ByteDfa>,
    /// The merged product automaton over `tokens`, when it fits the
    /// state cap (one lookup per byte); otherwise the per-token scan.
    pub(crate) merged: Option<MergedByteDfa>,
}

pub(crate) fn compile(lexer: &Lexer<char>) -> Option<ByteLexer> {
    let ws_leaves = lexer.whitespace().leaves();
    let ws_char = lexer.whitespace().compile_dfa().ok()?;
    let ws = compile_byte_dfa(&ws_char, &ws_leaves);
    let mut tokens = Vec::with_capacity(lexer.regexes().len());
    for r in lexer.regexes() {
        let leaves = r.leaves();
        let d = r.compile_dfa().ok()?;
        tokens.push(compile_byte_dfa(&d, &leaves));
    }
    let ws_bytes = single_char_ws(lexer.whitespace());
    if let Some(bytes) = &ws_bytes
        && bytes.is_empty()
    {
        return None;
    }
    let merged = compile_merged(&tokens);
    Some(ByteLexer {
        ws_bytes,
        ws,
        tokens,
        merged,
    })
}

/// A byte lexer that skips nothing: `ws` is the empty language, so the
/// whitespace step of [`ByteLexer::next_span`] and
/// [`ByteLexer::scan_step`] matches nothing and tokens abut. A raw
/// lexer mode (`crate::modes`).
pub(crate) fn compile_without_ws(tokens: &[Re<char>]) -> Option<ByteLexer> {
    let ws_char = Re::<char>::Empty.compile_dfa().ok()?;
    let ws = compile_byte_dfa(&ws_char, &std::collections::BTreeSet::new());
    let mut compiled = Vec::with_capacity(tokens.len());
    for r in tokens {
        let leaves = r.leaves();
        let d = r.compile_dfa().ok()?;
        compiled.push(compile_byte_dfa(&d, &leaves));
    }
    let merged = compile_merged(&compiled);
    Some(ByteLexer {
        ws_bytes: None,
        ws,
        tokens: compiled,
        merged,
    })
}

/// A `Lexer`-shaped bundle without re-running the checks (the
/// `lexer!` macro already ran them at expansion time) — the facts'
/// construction path.
pub(crate) fn compile_raw_lexer(
    ws: &Re<char>,
    tokens: &[Re<char>],
) -> Option<ByteLexer> {
    compile(&make_lexer_unchecked(ws, tokens))
}

/// A `Lexer` over a raw description without re-running the checks —
/// the checks are the `lexer!` macro's job at expansion time.
pub(crate) fn make_lexer_unchecked(
    ws: &Re<char>,
    tokens: &[Re<char>],
) -> Lexer<char> {
    // separator: any byte from ws (the checks pin ws ⊇ {sep}); a
    // stand-in that satisfies compile's structural needs.
    Lexer::new_unchecked(' ', ws.clone(), tokens.to_vec())
}

/// The raw-alphabet twin of [`compile`]: `Re<u8>` token sets compile
/// straight to byte automata (no trie, no decoder), the merged
/// product and run detection are shared unchanged.
pub(crate) fn compile_raw(lexer: &Lexer<u8>) -> Option<ByteLexer> {
    let ws = compile_raw_dfa(&lexer.whitespace().compile_dfa().ok()?);
    let mut tokens = Vec::with_capacity(lexer.regexes().len());
    for r in lexer.regexes() {
        tokens.push(compile_raw_dfa(&r.compile_dfa().ok()?));
    }
    let ws_bytes = raw_ws_bytes(lexer.whitespace());
    if let Some(bytes) = &ws_bytes
        && bytes.is_empty()
    {
        return None;
    }
    let merged = compile_merged(&tokens);
    Some(ByteLexer {
        ws_bytes,
        ws,
        tokens,
        merged,
    })
}

impl MergedByteDfa {
    /// The emission view of these tables (single-sourced here: the
    /// engine accessor and the facts accessor both delegate, so the
    /// `lexer!` fallback and the analysis can never drift).
    pub(crate) fn automaton_data(&self) -> MergedAutomatonData {
        MergedAutomatonData {
            transitions: self.transitions.clone(),
            accepting: self.accepting.clone(),
            runs: self.runs.clone(),
            any_runs: self.any_runs,
            first_run: self.first_run,
            start: self.start,
        }
    }
}

impl ByteLexer {
    /// The merged automaton's tables, when it fit the state cap.
    pub fn merged_automaton_data(&self) -> Option<MergedAutomatonData> {
        Some(self.merged.as_ref()?.automaton_data())
    }

    /// Lexes a UTF-8 string into byte-offset spans. Errors carry byte
    /// offsets. Semantics are identical to the char-level
    /// [`Lexer::lex_spans`] with byte-length spans; enforced by
    /// differential tests.
    pub fn lex_str(&self, input: &str) -> Result<Vec<Spanned>, LexError> {
        self.lex_bytes(input.as_bytes())
    }

    /// Lexes raw bytes — the `Re<u8>` alphabet's entry (same tables,
    /// same errors; the input need not be UTF-8).
    pub fn lex_bytes(&self, bytes: &[u8]) -> Result<Vec<Spanned>, LexError> {
        // The hot loop stays inline (a per-token call through
        // `next_span` measured ~25 percent slower); `next_span` remains
        // the pull primitive for on-demand callers.
        let mut pos = 0usize;
        // ~1 token per 8 bytes of source is a sound first guess; growth
        // resumes from there if the guess is short.
        let mut out = Vec::with_capacity(bytes.len() / 8 + 1);
        let mut states: Vec<u32> = Vec::with_capacity(self.tokens.len());
        loop {
            // The ws block below duplicates `next_span`'s verbatim:
            // a shared `#[inline] fn skip_ws` measured **+23.4%** on
            // xml lex (5.39 vs 4.39 ms, idle machine, p = 0.00) —
            // this loop's codegen is layout-sensitive enough that
            // even a one-match extraction costs; recorded as an
            // anti-result next to the `next_span` −25% note.
            pos = match &self.ws_bytes {
                Some(ws) => skip_ws_run(bytes, pos, ws),
                None => {
                    let mut p = pos;
                    while let Some(n) = self.ws.longest_prefix_at(bytes, p)
                        && n > 0
                    {
                        p += n;
                    }
                    p
                }
            };
            if pos == bytes.len() {
                return Ok(out);
            }
            // The merged automaton first: its run states skip class
            // runs 8 bytes at a time, which beat per-byte group scans
            // by 2.2x measured on a quiet machine — the runtime group
            // consultation that used to sit here is reverted.
            let matched = match &self.merged {
                Some(merged) => merged.scan_at(bytes, pos),
                None => self.scan_tokens_at(bytes, pos, &mut states),
            };
            match matched {
                Some((kind, len)) => {
                    out.push(Spanned { kind, start: pos, len });
                    pos += len;
                }
                None => {
                    return Err(stuck_error_lex(&self.merged, &self.tokens, bytes, pos))
                }
            }
        }
    }

    /// Lexes the next token on demand: skips whitespace at `pos`,
    /// advances `pos` past the token, and returns `None` at end of
    /// input. Nothing is materialized — the lazy cursor underneath
    /// streaming deserializers.
    pub fn next_span(
        &self,
        input: &str,
        pos: &mut usize,
    ) -> Result<Option<Spanned>, LexError> {
        let bytes = input.as_bytes();
        // 1. Skip whitespace: run skip when structurally possible.
        // (Duplicated from `lex_str` deliberately — see the +23.4%
        // anti-result note there.)
        *pos = match &self.ws_bytes {
            Some(ws) => skip_ws_run(bytes, *pos, ws),
            None => {
                let mut p = *pos;
                while let Some(n) = self.ws.longest_prefix_at(bytes, p)
                    && n > 0
                {
                    p += n;
                }
                p
            }
        };
        if *pos == bytes.len() {
            return Ok(None);
        }
        // 2. Maximal munch: the merged automaton when available, the
        //    per-token scan otherwise (a fresh scratch, cold path).
        let matched = match &self.merged {
            Some(merged) => merged.scan_at(bytes, *pos),
            None => self.scan_tokens_at(bytes, *pos, &mut Vec::new()),
        };
        match matched {
            Some((kind, len)) => {
                let span = Spanned { kind, start: *pos, len };
                *pos += len;
                Ok(Some(span))
            }
            None => Err(stuck_error_lex(&self.merged, &self.tokens, bytes, *pos)),
        }
    }

    /// The one-token core of [`next_span`] over raw bytes with **no
    /// whitespace handling** — maximal munch at `at`, for the compiled
    /// pull form's runtime twin (the OnceLock tier: grammars whose
    /// merged automaton blew the state cap). `Ok(None)` only when
    /// `at >= bytes.len()`; the caller owns ws and the end check.
    /// Deliberately not folded into `next_span` — that loop's codegen
    /// is measured (the −25%/+23.4% notes above).
    pub fn next_span_at(
        &self,
        bytes: &[u8],
        at: usize,
    ) -> Result<Option<(usize, usize)>, LexError> {
        if at >= bytes.len() {
            return Ok(None);
        }
        let matched = match &self.merged {
            Some(merged) => merged.scan_at(bytes, at),
            None => self.scan_tokens_at(bytes, at, &mut Vec::new()),
        };
        match matched {
            Some((kind, len)) => Ok(Some((kind, len))),
            None => Err(stuck_error_lex(&self.merged, &self.tokens, bytes, at)),
        }
    }

    /// One streaming step over a caller-owned chunk
    /// (docs/streaming.md — the type-level contract: this engine owns
    /// no buffer). `base` is the stream offset of `chunk[0]`; `pos`
    /// is the stream-absolute cursor and must lie within
    /// `base..=base + chunk.len()`; `last` declares that no more
    /// input will ever arrive past this chunk (EOF semantics —
    /// unterminated tokens take the same degraded maximal munch the
    /// resident engine takes at end of input).
    ///
    /// The caller's only obligation is on
    /// [`Step::NeedInput`]: keep the bytes from `carry_from` (an
    /// empty keep when the cursor already sits at the chunk edge),
    /// obtain more, and call again — retrying a straddling token from
    /// its start is exact because maximal munch is a pure function of
    /// (bytes, start).
    pub fn scan_step(
        &self,
        chunk: &[u8],
        base: u64,
        pos: &mut u64,
        last: bool,
    ) -> Step {
        debug_assert!(
            *pos >= base && (*pos - base) as usize <= chunk.len(),
            "the cursor must sit inside the chunk"
        );
        // Whitespace is consumed as seen: a ws run cut at the chunk
        // edge needs no carry — ws is no token, and the next chunk
        // resumes skipping wherever it starts.
        let mut i = (*pos - base) as usize;
        i = match &self.ws_bytes {
            Some(ws) => skip_ws_run(chunk, i, ws),
            None => {
                let mut p = i;
                while let Some(n) = self.ws.longest_prefix_at(chunk, p)
                    && n > 0
                {
                    p += n;
                }
                p
            }
        };
        *pos = base + i as u64;
        if i == chunk.len() {
            return if last {
                Step::Done
            } else {
                Step::NeedInput { carry_from: *pos }
            };
        }
        let token_start = *pos;
        let (live, best) = match &self.merged {
            Some(m) => m.scan_dead_live(chunk, i),
            None => {
                let mut states = Vec::new();
                self.scan_tokens_dead_live(chunk, i, &mut states)
            }
        };
        if live && !last {
            // The automaton was still alive at the edge: a longer
            // token may exist beyond it, so the resident answer
            // (best-so-far) is not yet final.
            return Step::NeedInput {
                carry_from: token_start,
            };
        }
        match best {
            Some((kind, len)) => {
                *pos = token_start + len as u64;
                Step::Token {
                    kind,
                    start: token_start,
                    end: token_start + len as u64,
                }
            }
            None => {
                let mut err =
                    stuck_error_lex(&self.merged, &self.tokens, chunk, i);
                // The error paths report chunk-relative offsets; the
                // streaming contract is stream-absolute.
                err.offset = token_start as usize;
                Step::Stuck(err)
            }
        }
    }

    fn scan_tokens_at(
        &self,
        bytes: &[u8],
        from: usize,
        states: &mut Vec<u32>,
    ) -> Option<(usize, usize)> {
        self.scan_tokens_dead_live(bytes, from, states).1
    }

    /// The per-token lockstep walk with edge liveness (see
    /// [`MergedByteDfa::scan_dead_live`]) — dead only when every
    /// component is dead.
    fn scan_tokens_dead_live(
        &self,
        bytes: &[u8],
        from: usize,
        states: &mut Vec<u32>,
    ) -> (bool, Option<(usize, usize)>) {
        let dfas = &self.tokens;
        if dfas.is_empty() {
            return (false, None);
        }
        states.clear();
        states.extend(dfas.iter().map(|d| d.start));
        let mut best: Option<(usize, usize)> = None; // (kind, byte len)
        let mut i = from;
        while i < bytes.len() {
            let b = bytes[i];
            let mut any_alive = false;
            for (kind, dfa) in dfas.iter().enumerate() {
                let s = states[kind];
                if s == 0 {
                    continue;
                }
                let next = dfa.trans(s, b);
                states[kind] = next;
                if next != 0 {
                    any_alive = true;
                    if dfa.is_accepting(next) {
                        best = Some((kind, i + 1 - from));
                    }
                }
            }
            if !any_alive {
                return (false, best);
            }
            i += 1;
        }
        (true, best)
    }
}

#[cfg(test)]
mod tests {
    use crate::lex::Lexer;
    use crate::re::Re;

    fn s(x: &str) -> Re<char> {
        Re::string(x.chars())
    }

    /// Keywords sharing prefixes with an identifier class, `<<`/`<`
    /// maximal munch, and a quote-delimited string whose content state
    /// is a run state (two exit needles plus all high bytes): the
    /// product automaton actually branches, and the SWAR skip fires.
    fn prefix_sharing_lexer() -> Lexer<char> {
        let ab = Re::set(['a', 'b']);
        let mut ident = ab.plus();
        for kw in ["ab", "aab", "aa"] {
            ident = ident.inter(s(kw).complement());
        }
        let string = Re::sym('"')
            .concat(Re::not_set(['"', '\\']).star())
            .concat(Re::sym('"'));
        Lexer::new(
            ' ',
            Re::sym(' '),
            vec![
                s("ab"),
                s("aab"),
                s("aa"),
                ident,
                s("<<"),
                s("<"),
                Re::sym('='),
                string,
            ],
        )
        .unwrap()
    }

    #[test]
    fn digit_bodies_are_not_run_states() {
        // A number's digit state self-loops on [0-9] and exits on
        // hundreds of bytes: the needle form cannot represent it, and
        // the ranges form (a compact continuation class) was measured a
        // net loss on the short runs real documents are full of — see
        // the note on `RunSkip`. Detection must leave it a plain walked
        // state; maximal munch through `.`, `e` and non-digits still
        // holds below.
        let d = Re::set('0'..='9');
        let num = d.clone()
            .plus()
            .concat(Re::sym('.').concat(d.clone().plus()).opt())
            .concat(
                Re::sym('e')
                    .concat(d.plus())
                    .opt(),
            );
        let ident = Re::set('a'..='z').plus();
        let lexer =
            Lexer::new(' ', Re::sym(' '), vec![num, ident.clone()]).unwrap();
        let byte = lexer.compile_bytes().unwrap();
        let data = byte.merged_automaton_data().unwrap();
        assert!(
            data.runs.iter().all(|r| r.is_none()),
            "digit body states are deliberately not run states"
        );
        // The string-run shape must still be a run state.
        let string = Re::sym('"')
            .concat(Re::not_set(['"', '\\']).star())
            .concat(Re::sym('"'));
        let lexer2 =
            Lexer::new(' ', Re::sym(' '), vec![string, ident]).unwrap();
        let data2 = lexer2.compile_bytes().unwrap().merged_automaton_data().unwrap();
        assert!(
            data2.runs.iter().any(|r| r.is_some()),
            "the string body state should stay a run state"
        );
        assert!(
            data2.first_run > 0 && (data2.first_run as usize) < data2.runs.len(),
            "run states form a non-empty suffix of the state ids"
        );

        // Behavior through both engines' run paths.
        let inputs = [
            "12345678901234567890 xyz",
            "3.141592653589793 2e10",
            "0.5e3",
            "999999999999 e",
            "12e x",
            "1 e3",
            "abc 42 def",
        ];
        for input in inputs {
            let merged = byte.lex_str(input).unwrap();
            // Reference char engine as oracle.
            let reference = lexer.lex_spans(input.chars()).unwrap();
            assert_eq!(
                merged.len(),
                reference.len(),
                "token count on {input:?}"
            );
            for (m, r) in merged.iter().zip(reference.iter()) {
                assert_eq!(
                    (m.start, m.len),
                    (r.start, r.len),
                    "span on {input:?}"
                );
                assert_eq!(m.kind, r.kind, "kind on {input:?}");
            }
        }
    }

    #[test]
    fn merged_scan_matches_per_token_scan() {
        let lexer = prefix_sharing_lexer();
        let byte = lexer.compile_bytes().unwrap();
        assert!(
            byte.merged.is_some(),
            "the prefix-sharing set should fit the state cap"
        );
        let merged = byte.merged.as_ref().unwrap();
        assert!(
            merged.runs.iter().any(|r| r.is_some()),
            "the string token's content state should be a run state"
        );

        // Exhaustive over the interesting alphabet, every position:
        // merged and per-token scans must agree, and both must agree
        // with the char-level engine.
        let alphabet = [b'a', b'b', b'<', b'=', b' ', b'"', b'\\'];
        let mut inputs: Vec<Vec<u8>> = vec![Vec::new()];
        for _ in 0..4 {
            let mut next = Vec::new();
            for seq in &inputs {
                for &c in &alphabet {
                    let mut x = seq.clone();
                    x.push(c);
                    next.push(x);
                }
            }
            inputs.extend(next);
        }
        let mut states = Vec::new();
        for bytes in &inputs {
            for from in 0..=bytes.len() {
                assert_eq!(
                    merged.scan_at(bytes, from),
                    byte.scan_tokens_at(bytes, from, &mut states),
                    "merged/per-token divergence on {:?} at {from}",
                    String::from_utf8_lossy(bytes)
                );
            }
            let text = std::str::from_utf8(bytes).unwrap();
            // Errors pin by offset: the byte engine computes an
            // expected set, the char engine reports position only.
            let project = |r: Result<Vec<crate::lex::Spanned>, crate::lex::LexError>| {
                r.map(|v| v.into_iter().map(|t| (t.kind, t.start, t.len)).collect::<Vec<_>>())
                    .map_err(|e| e.offset)
            };
            assert_eq!(
                project(lexer.lex_spans(text.chars())),
                project(byte.lex_str(text)),
                "byte/char divergence on {text:?}"
            );
        }
    }

    #[test]
    fn merged_declines_empty_token_set() {
        let lexer = Lexer::new(' ', Re::sym(' '), vec![]).unwrap();
        let byte = lexer.compile_bytes().unwrap();
        assert!(byte.merged.is_none());
    }

    #[test]
    fn next_span_at_agrees_with_next_span_at_token_starts() {
        // The compiled pull form's runtime twin (the OnceLock tier's
        // `__parso_scan_at`) must answer exactly what the resident
        // pull answers at every token start — same token, same error,
        // byte-level, ws-free.
        let lexer = prefix_sharing_lexer();
        let byte = lexer.compile_bytes().unwrap();
        for doc in [
            "ab aab << < = \"a b\" aa",
            "aab abab < ab",
            "=<ab",
            "\"\"",
        ] {
            // The resident walk names the token starts.
            let mut pos = 0usize;
            let mut starts = Vec::new();
            while let Some(t) = byte.next_span(doc, &mut pos).unwrap() {
                starts.push((t.kind, t.start, t.len));
            }
            for (kind, start, len) in &starts {
                assert_eq!(
                    byte.next_span_at(doc.as_bytes(), *start),
                    Ok(Some((*kind, *len))),
                    "token at {start} in {doc:?}"
                );
            }
            // A byte no token starts at: the same stuck error the
            // resident pull reports, offset included.
            for bad in [0xff, b'#'] {
                let doc = format!("ab {}", bad as char);
                let mut pos = 0usize;
                let err = loop {
                    match byte.next_span(&doc, &mut pos) {
                        Ok(Some(_)) => continue,
                        Ok(None) => {
                            panic!("expected a stuck error in {doc:?}")
                        }
                        Err(e) => break e,
                    }
                };
                assert_eq!(
                    byte.next_span_at(doc.as_bytes(), pos),
                    Err(err),
                    "stuck at {pos} in {doc:?}"
                );
            }
        }
        // Past the end is the caller's business — `None`, never a
        // panic.
        assert_eq!(byte.next_span_at(b"ab", 2), Ok(None));
    }
}
