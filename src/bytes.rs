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

/// A byte-level fast lexer compiled from a [`Lexer<char>`]; see the
/// [module](self) docs for the construction. Construct via
/// [`Lexer::compile_bytes`].
pub struct ByteLexer {
    /// Fast path: whitespace is a run over this byte set.
    ws_bytes: Option<Vec<u8>>,
    /// General path: whitespace as a byte DFA.
    ws: ByteDfa,
    tokens: Vec<ByteDfa>,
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
    Some(ByteLexer {
        ws_bytes,
        ws,
        tokens,
    })
}

impl ByteLexer {
    /// Lexes a UTF-8 string into byte-offset spans. Errors carry byte
    /// offsets. Semantics are identical to the char-level
    /// [`Lexer::lex_spans`] with byte-length spans; enforced by
    /// differential tests.
    pub fn lex_str(&self, input: &str) -> Result<Vec<Spanned>, LexError> {
        let bytes = input.as_bytes();
        let mut pos = 0usize;
        let mut out = Vec::new();
        let mut states: Vec<u32> = Vec::with_capacity(self.tokens.len());
        loop {
            // 1. Skip whitespace: run skip when structurally possible.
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
            // 2. Maximal munch across all token automata in one pass.
            match self.scan_tokens_at(bytes, pos, &mut states) {
                Some((kind, len)) => {
                    out.push(Spanned { kind, start: pos, len });
                    pos += len;
                }
                None => return Err(LexError { offset: pos }),
            }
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
