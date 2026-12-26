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

use crate::typed::{Tok, TokSource};
use crate::{Error, Spanned};
use parso_core::source::ScanSource;

/// The grammar's baked scanner (lexer! emitted the tables at
/// expansion — static data, no runtime construction).
use crate::jsontoken::JsonToken as Sc;

/// The path stack the walk maintains: per-container frames (keys and
/// array indices), pushed and popped as the walk opens them — cheaper
/// than the batch sources' reconstruct-on-error walk, and sound
/// because the walk knows its frames as it goes. Keys are the
/// lowering's field-name literals (`&'static str`), so maintaining
/// the path allocates nothing per field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub key: FrameKey,
    pub index: Option<usize>,
}

/// A frame's key: the derive's literals (no allocation) or a DOM's
/// runtime key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameKey {
    Static(&'static str),
    Runtime(String),
}

impl FrameKey {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            FrameKey::Static(s) => s,
            FrameKey::Runtime(s) => s,
        }
    }
}

/// The maintained path shared by the pull sources (the fused cursor,
/// the simd mask source): frames + depth with the hooks the walk
/// calls, and the rendered path for errors.
pub(crate) struct PathFrames {
    frames: Vec<Frame>,
    depth: u32,
    max_depth: u32,
}

impl PathFrames {
    pub(crate) fn new() -> Self {
        PathFrames {
            frames: Vec::new(),
            depth: 0,
            max_depth: 128,
        }
    }

    pub(crate) fn push(
        &mut self,
        key: &'static str,
        offset: usize,
    ) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(Error::syntax(offset, "nesting limit exceeded"));
        }
        self.frames.push(Frame {
            key: FrameKey::Static(key),
            index: None,
        });
        Ok(())
    }

    pub(crate) fn pop(&mut self) {
        self.depth -= 1;
        self.frames.pop();
    }

    pub(crate) fn set_key(&mut self, key: &'static str) {
        if let Some(last) = self.frames.last_mut() {
            last.key = FrameKey::Static(key);
        }
    }

    /// The runtime-key twin (a DOM's keys) — one allocation, fused
    /// sources only (the batch source reconstructs paths).
    pub(crate) fn set_key_dyn(&mut self, key: &str) {
        if let Some(last) = self.frames.last_mut() {
            last.key = FrameKey::Runtime(key.to_owned());
        }
    }

    pub(crate) fn bump(&mut self) {
        if let Some(last) = self.frames.last_mut() {
            last.index = Some(last.index.map_or(0, |i| i + 1));
        }
    }

    /// The current path rendered (errors only).
    pub(crate) fn path(&self) -> String {
        let mut p = String::new();
        for frame in &self.frames {
            if frame.key.as_str().is_empty() {
                continue;
            }
            if !p.is_empty() {
                p.push('.');
            }
            p.push_str(frame.key.as_str());
            if let Some(i) = frame.index {
                p.push_str(&format!("[{i}]"));
            }
        }
        p
    }

    /// The stack depth (a rewind checkpoint).
    pub(crate) fn mark(&self) -> usize {
        self.frames.len()
    }

    /// Truncates to a checkpoint — frames AND depth together (the
    /// failed try pushed both).
    pub(crate) fn truncate(&mut self, len: usize) {
        while self.frames.len() > len {
            self.frames.pop();
            self.depth -= 1;
        }
    }

    /// The frames (the adapter's path_here).
    pub(crate) fn frames(&self) -> &[Frame] {
        &self.frames
    }
}

/// The fused pull cursor over a resident input: the compiled pull
/// core ([`ScanSource`] — ws skip, one `scan_one` per token, the
/// sticky `LexError` mapped at the boundary) plus json's maintained
/// path and the walk's json-flavored helpers.
pub struct FusedCursor<'i> {
    core: ScanSource<'i, Sc>,
    path: PathFrames,
}

impl<'i> FusedCursor<'i> {
    pub fn new(input: &'i str) -> Result<Self, Error> {
        Ok(FusedCursor {
            core: ScanSource::new(input),
            path: PathFrames::new(),
        })
    }

    /// Scans the next token from the cursor — the register protocol:
    /// one 12-byte `Tok`, no `Result` on the hot path; a stuck byte
    /// returns [`TK_END`] and records the error for
    /// [`FusedSource::take_sticky`].
    #[inline]
    pub fn next_tok(&mut self) -> Tok {
        self.core.next_tok()
    }

    /// The recorded scanner failure, when the last pull stuck.
    pub fn take_sticky(&mut self) -> Option<Error> {
        self.core.take_sticky().map(Error::from_lex)
    }

    pub fn clear_sticky(&mut self) {
        self.core.clear_sticky();
    }

    /// Container bookkeeping (a frame per container, not per token).
    pub fn enter(&mut self, key: &'static str) -> Result<(), Error> {
        let at = self.core.offset();
        self.path.push(key, at)
    }

    pub fn exit(&mut self) {
        self.path.pop();
    }

    /// The array frame's element index (the walk bumps it per
    /// element: `listeners[1]`).
    pub fn bump_index(&mut self) {
        self.path.bump();
    }

    /// The current path rendered (errors only).
    pub fn path(&self) -> String {
        self.path.path()
    }

    /// The next token's byte offset (errors).
    pub fn offset(&self) -> usize {
        self.core.offset()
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

    /// The resident input (the adapter's `text`/`input`).
    pub fn input(&self) -> &'i str {
        self.core.input()
    }

    /// The byte under the cursor (the adapter's index protocol).
    pub fn index(&self) -> usize {
        self.core.index()
    }

    pub fn set_index(&mut self, i: usize) {
        self.core.set_index(i);
    }

    pub fn text(&self, span: Spanned) -> &str {
        self.core.text(span)
    }

    /// Skips one value with the grammar's recognizer for `value`, one
    /// pull per token: every skipped byte is touched once, and what is
    /// skipped is held to the grammar.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        /// The cursor with the one token of lookahead the recognizer
        /// asks for. A value ends on its own last token, so nothing is
        /// left peeked when the skip succeeds.
        struct Pulls<'c, 'i> {
            cur: &'c mut FusedCursor<'i>,
            next: Option<Tok>,
        }
        impl parso_core::source::Kinds for Pulls<'_, '_> {
            #[inline(always)]
            fn peek_kind(&mut self) -> u8 {
                match self.next {
                    Some(t) => t.kind,
                    None => {
                        let t = self.cur.next_tok();
                        self.next = Some(t);
                        t.kind
                    }
                }
            }
            #[inline(always)]
            fn advance(&mut self) {
                self.next = None;
            }
        }
        let mut pulls = Pulls { cur: self, next: None };
        let mut stack = Vec::new();
        let Err(state) = crate::json_grammar::skip_value(&mut pulls, &mut stack) else {
            debug_assert!(pulls.next.is_none(), "a value ends on its own token");
            return Ok(());
        };
        let t = match pulls.next {
            Some(t) => t,
            None => self.next_tok(),
        };
        if t.is_end() {
            if let Some(e) = self.core.drain_sticky() {
                return Err(Error::from_lex(e));
            }
            return Err(Error::syntax(
                self.core.offset(),
                "expected a value, found end of input",
            ));
        }
        let found = self.core.text(Spanned {
            kind: t.kind as usize,
            start: t.start as usize,
            len: t.len as usize,
        });
        Err(Error::syntax(
            t.start as usize,
            format!(
                "expected {}, found `{}`",
                crate::expected_list(crate::json_grammar::skip_value_expected(state)),
                found.escape_debug()
            ),
        ))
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

impl<'a> TokSource<'a, Error> for FusedSource<'a> {
    #[inline]
    fn next_tok(&mut self) -> Tok {
        self.cursor.next_tok()
    }
    #[inline]
    fn take_sticky(&mut self) -> Option<Error> {
        self.cursor.take_sticky()
    }
    fn clear_sticky(&mut self) {
        self.cursor.clear_sticky();
    }
    fn frame_mark(&self) -> usize {
        self.cursor.path.mark()
    }
    fn frame_truncate(&mut self, len: usize) {
        self.cursor.path.truncate(len);
    }
    fn offset(&self) -> usize {
        self.cursor.offset()
    }
    fn text(&self, span: Spanned) -> &str {
        self.cursor.text(span)
    }
    // The raw arrays do not exist — the lowered index-mode derive
    // cannot ride this source (by design; pull-mode is the tier). The
    // driver tier never calls these.
    fn pairs(&self) -> &[(u32, u32)] {
        &[]
    }
    fn kinds(&self) -> &[u8] {
        &[]
    }
    fn input(&self) -> &'a str {
        self.cursor.input()
    }
    fn index(&self) -> usize {
        self.cursor.index()
    }
    fn set_index(&mut self, i: usize) {
        self.cursor.set_index(i);
    }
    fn push_frame(&mut self, key: &'static str) {
        // The hook cannot fail (the walk checked depth at f_enter);
        // the depth still tracks.
        let _ = self.cursor.path.push(key, self.cursor.core.offset());
    }
    fn pop_frame(&mut self) {
        self.cursor.path.pop();
    }
    fn set_frame_key(&mut self, key: &'static str) {
        self.cursor.path.set_key(key);
    }
    fn set_frame_key_dyn(&mut self, key: &str) {
        self.cursor.path.set_key_dyn(key);
    }
    fn bump_frame(&mut self) {
        self.cursor.path.bump();
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        // the maintained stack IS the path (rendered from it; the
        // `at` parameter is honored only for the frames below it —
        // the walk's frames are current, which is where errors happen
        let _ = at;
        self.cursor
            .path
            .frames()
            .iter()
            .map(|f| (f.key.as_str().to_owned(), f.index))
            .collect()
    }
}
