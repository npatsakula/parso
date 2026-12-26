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
struct ByteDfa {
    transitions: Vec<u32>,
    accepting: Vec<bool>,
    start: u32,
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
struct MergedByteDfa {
    transitions: Vec<u32>,
    accepting: Vec<Option<usize>>,
    /// Per state: run-skip metadata where the row qualifies.
    runs: Vec<Option<RunSkip>>,
    /// Whether any state qualified — the hot loop is chosen once per
    /// lexer, so run-free lexers pay nothing for the machinery.
    any_runs: bool,
    start: u32,
}

/// A state whose row self-loops on a class large enough to scan with
/// SWAR chunks: at most 3 exact exit bytes, and either every byte
/// ≥ 0x80 exits (UTF-8 lead/continuation routing) or none do.
#[derive(Clone, Copy)]
struct RunSkip {
    needles: [u8; 3],
    n_needles: u8,
    high_exits: bool,
}

impl RunSkip {
    fn is_exit(&self, b: u8) -> bool {
        if self.high_exits && b >= 0x80 {
            return true;
        }
        let n = self.n_needles as usize;
        self.needles[..n].contains(&b)
    }
}

/// Detects a run state from the table row: exits among the low bytes
/// must fit 3 needles, and high bytes must exit uniformly (all or
/// none). Pure table reasoning — `trans(s, b) == s` for every skipped
/// byte, so skipping is sound by construction.
fn detect_run(transitions: &[u32], row_base: usize, s: u32) -> Option<RunSkip> {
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
        n_needles: n as u8,
        high_exits,
    })
}

impl MergedByteDfa {
    fn scan_at(&self, bytes: &[u8], from: usize) -> Option<(usize, usize)> {
        if self.any_runs {
            self.scan_at_runs(bytes, from)
        } else {
            self.scan_at_plain(bytes, from)
        }
    }

    /// The tight loop for run-free lexers: one lookup per byte,
    /// nothing else.
    fn scan_at_plain(&self, bytes: &[u8], from: usize) -> Option<(usize, usize)> {
        let mut state = self.start;
        let mut best: Option<(usize, usize)> = None; // (kind, byte len)
        let mut i = from;
        while i < bytes.len() {
            state = self.transitions[state as usize * 256 + bytes[i] as usize];
            if state == 0 {
                break;
            }
            i += 1;
            if let Some(kind) = self.accepting[state as usize] {
                best = Some((kind, i - from));
            }
        }
        best
    }

    /// The run-state loop: states with a large self-loop class skip
    /// chunks of bytes that contain no exit byte.
    fn scan_at_runs(&self, bytes: &[u8], from: usize) -> Option<(usize, usize)> {
        let mut state = self.start;
        let mut best: Option<(usize, usize)> = None; // (kind, byte len)
        let mut i = from;
        while i < bytes.len() {
            // Run-state fast path: whole chunks that contain no exit
            // byte stay in `state`, skipped 8 at a time.
            if let Some(run) = &self.runs[state as usize] {
                let mut j = i;
                'chunks: while j + 8 <= bytes.len() {
                    let mut chunk = [0u8; 8];
                    chunk.copy_from_slice(&bytes[j..j + 8]);
                    let v = u64::from_le_bytes(chunk);
                    let mut exit = false;
                    for needle in &run.needles[..run.n_needles as usize] {
                        if has_zero_byte(v ^ (*needle as u64 * LO)) {
                            exit = true;
                            break;
                        }
                    }
                    if !exit && run.high_exits && (v & HI) != 0 {
                        exit = true;
                    }
                    if exit {
                        break 'chunks;
                    }
                    j += 8;
                }
                while j < bytes.len() && !run.is_exit(bytes[j]) {
                    j += 1;
                }
                // bytes[i..j) kept the automaton in `state`: an
                // accepting run state accepted at every position, so
                // the furthest one is the best.
                if let Some(kind) = self.accepting[state as usize] {
                    best = Some((kind, j - from));
                }
                if j >= bytes.len() {
                    return best;
                }
                i = j;
                // Fall through: step the exit byte normally.
            }
            state = self.transitions[state as usize * 256 + bytes[i] as usize];
            if state == 0 {
                break;
            }
            i += 1;
            if let Some(kind) = self.accepting[state as usize] {
                best = Some((kind, i - from));
            }
        }
        best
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
    let mut any_runs = false;
    for s in 0..(transitions.len() / 256) {
        // State 0 is the dead sink: scanning never visits it, and it
        // would vacuously qualify (self-loop on everything).
        runs[s] = if s == 0 {
            None
        } else {
            detect_run(&transitions, s * 256, s as u32)
        };
        any_runs |= runs[s].is_some();
    }

    Some(MergedByteDfa {
        transitions,
        accepting,
        runs,
        any_runs,
        start,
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
    /// Per state: (needle bytes, needle count, high-bytes-exit).
    pub runs: Vec<([u8; 3], u8, bool)>,
    pub any_runs: bool,
    pub start: u32,
}

/// A byte-level fast lexer compiled from a [`Lexer<char>`]; see the
/// [module](self) docs for the construction. Construct via
/// [`Lexer::compile_bytes`].
pub struct ByteLexer {
    /// Fast path: whitespace is a run over this byte set.
    ws_bytes: Option<Vec<u8>>,
    /// General path: whitespace as a byte DFA.
    ws: ByteDfa,
    tokens: Vec<ByteDfa>,
    /// The merged product automaton over `tokens`, when it fits the
    /// state cap (one lookup per byte); otherwise the per-token scan.
    merged: Option<MergedByteDfa>,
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

impl ByteLexer {
    /// The merged automaton's tables, when it fit the state cap.
    pub fn merged_automaton_data(&self) -> Option<MergedAutomatonData> {
        let merged = self.merged.as_ref()?;
        Some(MergedAutomatonData {
            transitions: merged.transitions.clone(),
            accepting: merged.accepting.clone(),
            runs: merged
                .runs
                .iter()
                .map(|r| {
                    r.map(|run| (run.needles, run.n_needles, run.high_exits))
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|opt| opt.unwrap_or(([0; 3], 0, false)))
                .collect(),
            any_runs: merged.any_runs,
            start: merged.start,
        })
    }

    /// Lexes a UTF-8 string into byte-offset spans. Errors carry byte
    /// offsets. Semantics are identical to the char-level
    /// [`Lexer::lex_spans`] with byte-length spans; enforced by
    /// differential tests.
    pub fn lex_str(&self, input: &str) -> Result<Vec<Spanned>, LexError> {
        // The hot loop stays inline (a per-token call through
        // `next_span` measured ~25 percent slower); `next_span` remains
        // the pull primitive for on-demand callers.
        let bytes = input.as_bytes();
        let mut pos = 0usize;
        // ~1 token per 8 bytes of source is a sound first guess; growth
        // resumes from there if the guess is short.
        let mut out = Vec::with_capacity(bytes.len() / 8 + 1);
        let mut states: Vec<u32> = Vec::with_capacity(self.tokens.len());
        loop {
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
                None => return Err(LexError { offset: pos }),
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
            None => Err(LexError { offset: *pos }),
        }
    }

    fn scan_tokens_at(
        &self,
        bytes: &[u8],
        from: usize,
        states: &mut Vec<u32>,
    ) -> Option<(usize, usize)> {
        let dfas = &self.tokens;
        if dfas.is_empty() {
            return None;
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
                break;
            }
            i += 1;
        }
        best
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
            let project = |r: Result<Vec<crate::lex::Spanned>, _>| {
                r.map(|v| v.into_iter().map(|t| (t.kind, t.start, t.len)).collect::<Vec<_>>())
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
}
