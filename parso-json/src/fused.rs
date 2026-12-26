//! The fused cursor (docs/fused-walk.md rung 1): a pull scanner with
//! no batch — one token at a time, in registers, every scanning
//! decision data-driven from [`BridgeFacts`]. The uniform primitive:
//! `first_kind(byte)` dispatch, then the token's own DFA walked from
//! the cursor position to its longest accepting prefix — maximal
//! munch **with** grammar validation in the single walk. Structural
//! literals, strings, numbers, keywords all scan by it (a literal's
//! DFA accepts at 1). Nothing here knows the json grammar.
//!
//! The token stream must equal the emitted scanner's — spans, kinds,
//! verdicts — because both derive from the same automata; that
//! equality is the rung's differential.

use crate::typed::JsonSource;
use crate::{Error, Spanned};
use parso_core::simd_bridge::{bridge_facts, BridgeFacts};
use std::sync::OnceLock;

static FACTS: OnceLock<Option<BridgeFacts>> = OnceLock::new();

fn facts() -> Option<&'static BridgeFacts> {
    FACTS
        .get_or_init(|| crate::jsontok::__parso_simd_facts())
        .as_ref()
}

/// The path stack the walk maintains: per-container frames (keys and
/// array indices), pushed and popped as the walk opens them — cheaper
/// than the batch sources' reconstruct-on-error walk, and sound
/// because the walk knows its frames as it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub key: String,
    pub index: Option<usize>,
}

/// The fused pull cursor over a resident input.
pub struct FusedCursor<'i> {
    input: &'i str,
    pos: usize,
    /// One-token lookahead (the object loop's key peek).
    pending: Option<Spanned>,
    frames: Vec<Frame>,
    depth: u32,
    max_depth: u32,
}

impl<'i> FusedCursor<'i> {
    pub fn new(input: &'i str) -> Result<Self, Error> {
        if facts().is_none() {
            return Err(Error::custom(
                "fused cursor unavailable for this grammar",
            ));
        }
        Ok(FusedCursor {
            input,
            pos: 0,
            pending: None,
            frames: Vec::new(),
            depth: 0,
            max_depth: 128,
        })
    }

    fn bytes(&self) -> &[u8] {
        self.input.as_bytes()
    }

    fn skip_ws(&mut self) {
        let f = facts().expect("checked at construction");
        let ws: &Vec<u8> = &f.ws;
        let b = self.input.as_bytes();
        let mut p = self.pos;
        while p < b.len() && ws.contains(&b[p]) {
            p += 1;
        }
        self.pos = p;
    }

    /// Scans the next token from the cursor: first-kind dispatch,
    /// then the token's DFA to longest accepting. Advances the
    /// cursor past it.
    pub fn next_token(&mut self) -> Result<Option<Spanned>, Error> {
        if let Some(t) = self.pending.take() {
            return Ok(Some(t));
        }
        self.skip_ws();
        let f = facts().expect("checked at construction");
        let b = self.bytes();
        if self.pos >= b.len() {
            return Ok(None);
        }
        let start = self.pos;
        let Some(kind) = f.first_kind(b[start]) else {
            return Err(Error::syntax(
                start,
                format!("unexpected byte `{}`", b[start] as char),
            ));
        };
        match f.scan_dfa(kind as usize, b, start) {
            Some(len) => {
                self.pos = start + len;
                Ok(Some(Spanned {
                    kind: kind as usize,
                    start,
                    len,
                }))
            }
            None => Err(Error::syntax(
                start,
                format!("invalid token at byte {start}"),
            )),
        }
    }

    /// Peeks the next token without consuming (one-slot lookahead).
    pub fn peek(&mut self) -> Result<Option<Spanned>, Error> {
        match self.pending {
            Some(t) => Ok(Some(t)),
            None => {
                let t = self.next_token()?;
                if let Some(t) = t {
                    self.pending = Some(t);
                }
                Ok(self.pending)
            }
        }
    }

    /// Container bookkeeping (a frame per container, not per token).
    pub fn enter(&mut self, key: &str) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(Error::syntax(
                self.pos,
                "nesting limit exceeded",
            ));
        }
        self.frames.push(Frame {
            key: key.to_string(),
            index: None,
        });
        Ok(())
    }

    pub fn exit(&mut self) {
        self.depth -= 1;
        self.frames.pop();
    }

    /// The array frame's element index (the walk bumps it per
    /// element: `listeners[1]`).
    pub fn bump_index(&mut self) {
        if let Some(last) = self.frames.last_mut() {
            last.index = Some(last.index.map_or(0, |i| i + 1));
        }
    }

    /// The current path rendered (errors only).
    pub fn path(&self) -> String {
        let mut p = String::new();
        for frame in &self.frames {
            if frame.key.is_empty() {
                continue;
            }
            if !p.is_empty() {
                p.push('.');
            }
            p.push_str(&frame.key);
            if let Some(i) = frame.index {
                p.push_str(&format!("[{i}]"));
            }
        }
        p
    }

    /// The next token's byte offset (errors).
    pub fn offset(&self) -> usize {
        self.pending.map_or(self.pos, |t| t.start)
    }

    /// An error at the cursor with the maintained path.
    pub fn error_here(&self, what: impl std::fmt::Display) -> Error {
        let at = self.offset();
        let p = self.path();
        if p.is_empty() {
            Error::syntax(at, what)
        } else {
            Error::syntax(at, format!("{what} (path: .{p})"))
        }
    }

    /// Skips one value — depth counting over pulls; every skipped
    /// byte touched exactly once (the scanner would have walked them
    /// in its pass; no re-walk).
    pub fn skip_value(&mut self) -> Result<(), Error> {
        let mut depth = 0i64;
        loop {
            let Some(t) = self.next_token()? else {
                return Err(Error::syntax(
                    self.pos,
                    "expected a value, found end of input",
                ));
            };
            match t.kind {
                2 | 4 => depth += 1, // '{' '['
                3 | 5 => {
                    // '}' ']'
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                    if depth < 0 {
                        return Err(Error::syntax(
                            t.start,
                            "unexpected closing brace",
                        ));
                    }
                }
                _ => {
                    if depth == 0 {
                        return Ok(());
                    }
                }
            }
        }
    }
}

/// The `JsonSource` adapter: the driver tier and any batch consumer
/// can ride the fused cursor unchanged (tokens materialize one at a
/// time; `pairs`/`kinds` are NOT available — the driver-tier pulls
/// only, which is exactly the interface split the fused walk wants).
pub struct FusedSource<'i> {
    cursor: FusedCursor<'i>,
}

impl<'i> FusedSource<'i> {
    pub fn new(input: &'i str) -> Result<Self, Error> {
        Ok(FusedSource {
            cursor: FusedCursor::new(input)?,
        })
    }

    pub fn cursor(&mut self) -> &mut FusedCursor<'i> {
        &mut self.cursor
    }
}

impl<'a> JsonSource<'a> for FusedSource<'a> {
    fn next_token(&mut self) -> Result<Option<Spanned>, Error> {
        self.cursor.next_token()
    }
    fn offset(&self) -> usize {
        self.cursor.offset()
    }
    fn text(&self, span: Spanned) -> &str {
        let i = self.cursor.input;
        &i[span.start..span.start + span.len]
    }
    // The raw arrays do not exist — the lowered index-mode derive
    // cannot ride this source (by design; pull-mode is rung 2). The
    // driver tier never calls these.
    fn pairs(&self) -> &[(u32, u32)] {
        &[]
    }
    fn kinds(&self) -> &[u8] {
        &[]
    }
    fn input(&self) -> &'a str {
        self.cursor.input
    }
    fn index(&self) -> usize {
        self.cursor.pos
    }
    fn set_index(&mut self, i: usize) {
        self.cursor.pos = i;
        self.cursor.pending = None;
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        // the maintained stack IS the path (rendered from it; the
        // `at` parameter is honored only for the frames below it —
        // the walk's frames are current, which is where errors happen
        let _ = at;
        self.cursor
            .frames
            .iter()
            .map(|f| (f.key.clone(), f.index))
            .collect()
    }
}

// bridge_facts re-exported for symmetry with the simd source's docs
#[allow(unused_imports)]
use bridge_facts as _bridge_facts;
