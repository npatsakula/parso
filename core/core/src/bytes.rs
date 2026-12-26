//! The byte automata of a [`crate::lex::Lexer`]`<char>`, built while a
//! lexer is constructed: what the IR ([`crate::ir::LexIr`]) and the
//! macros' emission are made of. Nothing here scans; the IR does.
//!
//! Works for **any** token set, ASCII or not: each char-level automaton
//! is re-compiled over UTF-8 bytes. States carry a tiny UTF-8 decoder
//! (continuation bytes remaining + position in a trie of the non-ASCII
//! leaves' encodings); a completed sequence steps the char automaton at
//! its leaf — or at the shared "other" class when it diverged from
//! every leaf encoding. UTF-8 is prefix-free, so the trie is unambiguous,
//! and every byte is a single table lookup.
//!
//! The per-token automata are additionally merged into **one** product
//! automaton: a state is a tuple of per-token states, so scanning is a
//! single table lookup per byte instead of one per token regex. Check 2
//! (pairwise disjoint token languages) guarantees at most one component
//! accepts at any length, so every state carries a single kind tag and
//! longest-match needs no arbitration. Adversarial token sets can blow
//! the product up exponentially; past a state cap there is none, and the
//! IR walks the tokens' automata apart.

use std::collections::BTreeSet;
use std::collections::HashMap;

use crate::lex::LexError;
use crate::lex::Lexer;
use crate::re::Dfa;
use crate::re::Re;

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
    // is not a leaf; the walk steps over the surrogates, and where every
    // char is a leaf the class is empty and any stands for it.
    let other_rep = ('\u{80}'..=char::MAX).find(|c| !leaves.contains(c)).unwrap_or('\u{80}');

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

/// The tables of a language of text as a DFA over bytes: what `lang;`
/// in a `lexer!`/`parser!` emits, and what the `Lang` of
/// `parso-format` holds. The class of each byte — bytes of one class go
/// the same way from every state — the transitions at
/// `[state * width + class]`, and the accepting states. State 0 is
/// dead, 1 the start, as a `Lang` takes them.
#[derive(Clone, Debug)]
pub struct LangTables {
    /// The class of each byte.
    pub classes: [u8; 256],
    /// `[state * width + class]`: the state a byte of that class leads
    /// to.
    pub trans: Vec<u16>,
    /// How many classes there are: the width of a state's row.
    pub width: usize,
    /// Whether a state's language holds the empty text.
    pub accept: Vec<bool>,
}

impl LangTables {
    /// The tables of `re`'s language: its char DFA re-compiled over
    /// UTF-8 bytes ([`compile_byte_dfa`]), the states put in a `Lang`'s
    /// order — the dead sink 0, the start 1 — and the bytes gathered
    /// into classes by going the same way from every state. `None`
    /// where the automaton is past what the tables hold: more states
    /// and classes together than a `u16` transition addresses.
    pub fn of(re: &Re<char>) -> Option<LangTables> {
        let leaves = re.leaves();
        let dfa = re.compile_dfa().ok()?;
        let byte = compile_byte_dfa(&dfa, &leaves);
        let states = byte.accepting.len();
        // The class of a byte is its column of the table: two bytes of
        // one class go the same way from every state.
        let mut classes = [0u8; 256];
        let mut columns: HashMap<Vec<u32>, u8> = HashMap::new();
        let mut reps: Vec<u8> = Vec::new();
        for byte_value in 0..=u8::MAX {
            let column: Vec<u32> = (0..states).map(|s| byte.transitions[s * 256 + byte_value as usize]).collect();
            let class = match columns.get(&column) {
                Some(&class) => class,
                None => {
                    let class = reps.len() as u8;
                    columns.insert(column, class);
                    reps.push(byte_value);
                    class
                }
            };
            classes[byte_value as usize] = class;
        }
        // The states in their new order: the dead sink, the start, the
        // rest as the byte automaton numbered them. A start that is
        // dead — the empty language — is a clone of the sink at 1, no
        // other state being reachable.
        let start = byte.start as usize;
        let mut order: Vec<usize> = vec![0, start];
        order.extend((0..states).filter(|&s| s != 0 && s != start));
        let mut new_of = vec![0u16; states];
        for (new, &old) in order.iter().enumerate() {
            if !(new == 1 && old == 0) {
                new_of[old] = new as u16;
            }
        }
        let width = reps.len();
        let mut trans = vec![0u16; order.len() * width];
        let mut accept = vec![false; order.len()];
        for (new, &old) in order.iter().enumerate() {
            accept[new] = byte.accepting[old];
            for (class, &rep) in reps.iter().enumerate() {
                let to = byte.transitions[old * 256 + rep as usize];
                trans[new * width + class] = new_of[to as usize];
            }
        }
        (order.len() * width <= u16::MAX as usize).then_some(LangTables { classes, trans, width, accept })
    }
}

/// Cap on the merged product automaton; past this the lexer falls back
/// to the per-token scan (adversarial token sets are exponential).
const MERGED_STATE_LIMIT: usize = 4096;

/// Cap on the merged automaton's states times its tokens, each state's
/// row stepping every token on every byte: past it the per-token scan
/// too. The workspace's lexers come to 27,765 at most (TOML's); a
/// description of 400 literal operators, to 1.3M and a second's work.
const MERGED_WORK: usize = 1 << 18;

/// The merged token automaton: states are reachable tuples of per-token
/// byte-DFA states, so scanning is one table lookup per byte. Each
/// state's accepting tag is the (unique) accepting component — unique
/// because the token languages are pairwise disjoint (lexer check 2).
/// Measured note: packing the accepting tag into the transition words
/// (freeing the `accepting` side load) was tried twice and rejected —
/// the mask lands on the load→state→address critical path, and a
/// fixed-array row reference with `first_chunk` costs more still. The side table is small, L1-hot, and its load pipelines in
/// parallel; one unmodified load per byte is the shape that wins in
/// safe Rust.
#[derive(Clone, Debug)]
pub(crate) struct MergedByteDfa {
    pub(crate) transitions: Vec<u32>,
    pub(crate) accepting: Vec<Option<usize>>,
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
/// short-run from long-run grammars.
///
/// Nothing of the engine's own walk reads this: a run is a fact
/// [`crate::facts::TokenFacts`] reports of a token's own automaton.
/// The scanners printed from the IR pass such a state by its way, a
/// loop over the bytes of its set (`parso_core::ir::Way::Loop`); the
/// engine's walk does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunSkip {
    pub needles: [u8; 3],
    pub n: u8,
    /// The low bytes `0..below` exit too, as the IR's `Way::Needles`
    /// has them; 0 of a row `detect_run` takes.
    pub below: u8,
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
        below: 0,
        high_exits,
    })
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
        if states.len() >= MERGED_STATE_LIMIT || states.len() * tuple.len() > MERGED_WORK {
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

    Some(MergedByteDfa { transitions, accepting, start })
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

/// One streaming step over a caller-owned chunk (docs/streaming.md):
/// pure offsets, no borrowing — the event layer above adds per-call
/// borrows with the lifetime in its signature. `kind` is the token
/// index, a `usize`: a lexer built at run time may have more than 254
/// tokens.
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
/// `bytes` module's comment for the construction. Construct via
/// [`Lexer::compile_bytes`].
pub(crate) struct ByteLexer {
    /// Fast path: whitespace is a run over this byte set.
    pub(crate) ws_bytes: Option<Vec<u8>>,
    /// General path: whitespace as a byte DFA.
    pub(crate) ws: ByteDfa,
    pub(crate) tokens: Vec<ByteDfa>,
    /// The merged product automaton over `tokens`, when it fits the
    /// state cap (one lookup per byte); otherwise the per-token scan.
    pub(crate) merged: Option<MergedByteDfa>,
    /// Whether the ways are true of any bytes, the lexer being over
    /// bytes, or of whole characters alone.
    pub(crate) raw: bool,
}

impl ByteLexer {
    fn with(ws_bytes: Option<Vec<u8>>, ws: ByteDfa, tokens: Vec<ByteDfa>, raw: bool) -> ByteLexer {
        let merged = compile_merged(&tokens);
        ByteLexer { ws_bytes, ws, tokens, merged, raw }
    }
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
    Some(ByteLexer::with(ws_bytes, ws, tokens, false))
}

/// A byte lexer that skips nothing: `ws` is the empty language, so the
/// IR's whitespace step matches nothing and tokens abut. A raw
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
    Some(ByteLexer::with(None, ws, compiled, false))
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
/// product is shared unchanged.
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
    Some(ByteLexer::with(ws_bytes, ws, tokens, true))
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
    /// the IR passes by needles (two exits plus all high bytes): the
    /// product automaton actually branches.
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
    fn numbers_lex_by_the_ir_as_the_reference_does() {
        // A number's digit state self-loops on [0-9] and exits on
        // hundreds of bytes: the needle form cannot represent it, and
        // the ranges form (a compact continuation class) was measured a
        // net loss on the short runs real documents are full of — see
        // the note on `RunSkip`. Maximal munch through `.`, `e` and
        // non-digits still holds, by the IR.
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
            Lexer::new(' ', Re::sym(' '), vec![num, ident]).unwrap();
        // Maximal munch through the digits, by the IR.
        let ir = crate::ir::LexIr::of_text(&lexer).unwrap();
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
            let merged = ir.spans(input).unwrap();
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
    fn merged_scan_matches_the_reference() {
        let lexer = prefix_sharing_lexer();
        let byte = lexer.compile_bytes().unwrap();
        let _ = byte.merged.as_ref().expect("the prefix-sharing set should fit the state cap");
        // Exhaustive over the interesting alphabet: the IR of the merged
        // automaton agrees with the char-level engine.
        let ir = crate::ir::LexIr::of_text(&lexer).unwrap();
        let alphabet = [b'a', b'b', b'<', b'=', b' ', b'"', b'\\'];
        let mut inputs: Vec<Vec<u8>> = vec![Vec::new()];
        for _ in 0..4 {
            let longer: Vec<Vec<u8>> = inputs.iter().flat_map(|seq| alphabet.iter().map(|b| [&seq[..], &[*b]].concat())).collect();
            inputs.extend(longer);
        }
        for bytes in &inputs {
            let text = std::str::from_utf8(bytes).unwrap();
            // Errors pin by offset: the char engine reports position only.
            let ours = ir.spans(text).map(|v| v.into_iter().map(|t| (t.kind, t.start, t.len)).collect::<Vec<_>>());
            let ours = ours.map_err(|e| match e {
                crate::modes::ModedLexError::Stuck(e) => e.offset,
                e => panic!("{e:?}"),
            });
            let reference = lexer.lex_spans(text.chars()).map(|v| v.into_iter().map(|t| (t.kind, t.start, t.len)).collect::<Vec<_>>()).map_err(|e| e.offset);
            assert_eq!(ours, reference, "byte/char divergence on {text:?}");
        }
    }

    #[test]
    fn merged_declines_empty_token_set() {
        let lexer = Lexer::new(' ', Re::sym(' '), vec![]).unwrap();
        let byte = lexer.compile_bytes().unwrap();
        assert!(byte.merged.is_none());
    }

    // ------------------------------------------------------------------
    // `lang;`: the tables of a `Re<char>`'s language over bytes, held to
    // the engine's own automata — the check the plan says to write
    // first, that what the macros emit agrees with what `re` says.

    /// One state's step on a byte, by the tables' class of it.
    fn step(t: &super::LangTables, state: usize, byte: u8) -> usize {
        t.trans[state * t.width + t.classes[byte as usize] as usize] as usize
    }

    /// Whether the tables hold `text`: the walk `Lang::has` runs, as a
    /// function here so the tables' shape is what runs it.
    fn has(t: &super::LangTables, text: &str) -> bool {
        let (mut state, bytes) = (1usize, text.as_bytes());
        for &byte in bytes {
            state = step(t, state, byte);
        }
        t.accept[state]
    }

    /// The shortest text two table languages hold, by a breadth-first
    /// walk of their pairs of states: `Lang::shared` as a function, the
    /// dead states left out as it leaves them.
    fn shared(a: &super::LangTables, b: &super::LangTables) -> Option<Vec<u8>> {
        use std::collections::VecDeque;
        let (mut from, mut queue) = (std::collections::HashMap::new(), VecDeque::new());
        from.insert((1usize, 1usize), None);
        queue.push_back((1, 1));
        if a.accept[1] && b.accept[1] {
            return Some(Vec::new());
        }
        while let Some(pair) = queue.pop_front() {
            for byte in 0..=u8::MAX {
                let (ta, tb) = (step(a, pair.0, byte), step(b, pair.1, byte));
                if ta == 0 || tb == 0 || from.contains_key(&(ta, tb)) {
                    continue;
                }
                from.insert((ta, tb), Some((pair, byte)));
                if a.accept[ta] && b.accept[tb] {
                    let (mut text, mut at) = (Vec::new(), (ta, tb));
                    while let Some((was, byte)) = from[&at] {
                        text.push(byte);
                        at = was;
                    }
                    text.reverse();
                    return Some(text);
                }
                queue.push_back((ta, tb));
            }
        }
        None
    }

    /// Whether two `Re<char>` share a text, by the engine's own
    /// `re::Lang::meets`, both accepting being the pair it is asked of.
    fn meets(a: &Re<char>, b: &Re<char>) -> bool {
        let (la, lb) = (crate::re::Lang::of(a).unwrap(), crate::re::Lang::of(b).unwrap());
        la.meets(&lb, |sa, sb| la.accepts(sa) && lb.accepts(sb))
    }

    #[test]
    fn lang_tables_agree_with_the_re_engine() {
        let digits = |n: usize| Re::set('0'..='9').repeat(n, n);
        let stamp = Re::concat_all([
            digits(4),
            Re::sym('-'),
            digits(2),
            Re::sym('-'),
            digits(2),
            Re::sym('T'),
            digits(2),
            Re::sym(':'),
            digits(2),
            Re::sym(':'),
            digits(2),
            Re::sym('Z'),
        ]);
        // The stamp, or the date alone: what shares the shortest stamp.
        let date_time = stamp.clone().union(Re::concat_all([digits(4), Re::sym('-'), digits(2), Re::sym('-'), digits(2)]));
        let num = Re::set('0'..='9').plus();
        let ipv4 = Re::concat_all([num.clone(), Re::sym('.'), num.clone(), Re::sym('.'), num.clone(), Re::sym('.'), num]);
        let word = Re::set('a'..='z').plus();
        // Bytes past ASCII, in the leaves and out of them: the UTF-8
        // half of `compile_byte_dfa` is what tells these apart.
        let accented = s("é").concat(Re::not_set(['\0']));
        let quoted = s("\"").concat(Re::any().star()).concat(s("\""));

        // `has` is what the engine matches, whole input.
        for (re, texts) in [
            (&stamp, vec!["0000-00-00T00:00:00Z", "2026-11-22T10:00:00Z", "0000-00-00", "x", ""]),
            (&date_time, vec!["0000-00-00T00:00:00Z", "0000-00-00", "0000-00-0", ""]),
            (&ipv4, vec!["0.0.0.0", "127.0.0.1", "1.2.3", "1.2.3.4.5", ""]),
            (&word, vec!["a", "abc", "", "ab1"]),
            (&accented, vec!["éa", "éé", "é", ""]),
            (&quoted, vec![r#""""#, r#""ab""#, r#""é""#, "ab", "\""]),
            (&Re::Empty, vec!["", "a"]),
        ] {
            let tables = super::LangTables::of(re).expect("the automaton fits");
            for text in texts {
                assert_eq!(has(&tables, text), re.matches(text.chars()), "{text:?} of {re:?}");
            }
        }

        // The walk of the tables against `meets`, and the witness it
        // finds matched by both.
        for (a, b) in [
            (&stamp, &date_time),
            (&stamp, &ipv4),
            (&date_time, &ipv4),
            (&word, &ipv4),
            (&word, &quoted),
            (&accented, &quoted),
            (&s("é"), &s("中")),
            (&s("é").star(), &Re::Empty),
            (&Re::any().star(), &Re::Empty),
        ] {
            let (ta, tb) = (super::LangTables::of(a).expect("fits"), super::LangTables::of(b).expect("fits"));
            let walked = shared(&ta, &tb);
            let engine = meets(a, b);
            assert_eq!(walked.is_some(), engine, "{:?} and {:?}", a, b);
            if let Some(text) = walked {
                let text = String::from_utf8(text).expect("the walk finds a text");
                assert!(a.matches(text.chars()), "the witness {text:?} of {:?}", a);
                assert!(b.matches(text.chars()), "the witness {text:?} of {:?}", b);
            }
        }

        // The shortest shared text is what the walk finds.
        let (ta, tb) = (super::LangTables::of(&stamp).unwrap(), super::LangTables::of(&date_time).unwrap());
        assert_eq!(shared(&ta, &tb).unwrap(), b"0000-00-00T00:00:00Z");
        // The empty language holds nothing but its two dead states.
        let empty = super::LangTables::of(&Re::Empty).unwrap();
        assert_eq!((empty.width, empty.accept.len()), (1, 2));
        assert!(!has(&empty, ""));
    }
}
