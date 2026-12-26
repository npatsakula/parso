//! The token tier beneath the events (json's source ladder, the xml
//! instantiation): the pull protocol over xml's tokens, so the event
//! walk is generic over WHERE tokens come from instead of owning one
//! producer. Two instantiations today:
//!
//! * [`BatchSource`] — the resident classic: the emitted scanner's
//!   whole-document batch, lexed on the first pull (the receipts'
//!   winner for full walks — "interleaving scanner branches with the
//!   walk thrashes locality, batch beats interleaved");
//! * [`ScanTokSource`] — one step of the byte engine per token, tokens
//!   materializing exactly when the walk asks — the early-exit tier (a
//!   batch lexes the whole document even when the consumer stops at the
//!   first match; pulls stop when the walk stops).
//!
//! Both serve the same [`TokSource`] contract: `TK_END` + sticky
//! error, spans and verdicts identical to the emitted scanner —
//! pinned by the token-tier differential in `tests/xml.rs`.

use crate::{Error, Spanned};
use parso_core::lex::Step;
use parso_core::modes::{ModeStack, ModedByteLexer, ModedLexError};
use parso_core::source::{Tok, TokSource, TK_END};

/// One token per pull over the byte engine, with the mode stack beside it. No batch and
/// no allocation past the stack.
pub struct ScanTokSource<'a> {
    input: &'a str,
    engine: &'static ModedByteLexer,
    modes: ModeStack,
    pos: u64,
    sticky: Option<Error>,
}

impl<'a> ScanTokSource<'a> {
    pub fn new(input: &'a str) -> Self {
        ScanTokSource {
            input,
            engine: crate::xmllex::stepper(),
            modes: ModeStack::new(),
            pos: 0,
            sticky: None,
        }
    }
}

/// The offset contract the event cursor's `byte_offset` rides: the
/// NEXT token's start (ws skipped — what the next pull would skip),
/// or the end of input. Batch and pull sources must agree on it.
impl<'a> TokSource<'a, Error> for ScanTokSource<'a> {
    fn next_tok(&mut self) -> Tok {
        if self.sticky.is_some() {
            return Tok { kind: TK_END, start: 0, len: 0 };
        }
        match self.engine.scan_step(
            self.modes.current(),
            self.input.as_bytes(),
            0,
            &mut self.pos,
            true,
        ) {
            Step::Token { kind, start, end } => {
                if self.modes.apply(self.engine.transition(kind)).is_err() {
                    self.sticky = Some(Error::from_moded(ModedLexError::PopAtBase {
                        offset: start as usize,
                    }));
                    return Tok { kind: TK_END, start: 0, len: 0 };
                }
                Tok { kind: kind as u8, start: start as u32, len: (end - start) as u32 }
            }
            Step::Stuck(e) => {
                self.sticky = Some(Error::from_lex(e));
                Tok { kind: TK_END, start: 0, len: 0 }
            }
            Step::Done | Step::NeedInput { .. } => Tok { kind: TK_END, start: 0, len: 0 },
        }
    }
    fn take_sticky(&mut self) -> Option<Error> {
        self.sticky.clone()
    }
    fn clear_sticky(&mut self) {
        self.sticky = None;
    }
    fn offset(&self) -> usize {
        let mut pos = self.pos;
        match self.engine.scan_step(
            self.modes.current(),
            self.input.as_bytes(),
            0,
            &mut pos,
            true,
        ) {
            Step::Token { start, .. } => start as usize,
            Step::Stuck(e) => e.offset,
            _ => self.input.len(),
        }
    }
    fn text(&self, span: Spanned) -> &str {
        &self.input[span.start..span.start + span.len]
    }
    fn pairs(&self) -> &[(u32, u32)] {
        &[]
    }
    fn kinds(&self) -> &[u8] {
        &[]
    }
    fn input(&self) -> &'a str {
        self.input
    }
    fn index(&self) -> usize {
        self.pos as usize
    }
    /// Moves the position and not the modes, so going back needs the stack it had there.
    fn set_index(&mut self, i: usize) {
        self.pos = i as u64;
    }
}

/// The token batch: lexed whole on the first pull, so construction stays infallible. A
/// lex that fails goes back to the start on the pull tier, so the walk sees the tokens
/// before the failure and its own complaint about them comes first, as it does when
/// streaming: with modes, a tag's bad shape can sit before a later stuck byte. Stored in the
/// raw protocol's own format — parallel `(start, end)` pairs and
/// kinds — so the raw fast path (`pairs`/`kinds`) indexes what is
/// already there, no conversion.
enum Batch<'a> {
    /// Not yet materialized.
    Pending,
    /// The batch lex failed; the pull tier serves up to the failure and replays it.
    Failed(Box<ScanTokSource<'a>>),
    Ready {
        spans: Vec<(u32, u32)>,
        kinds: Vec<u8>,
    },
}

/// The resident batch source: the emitted scanner (baked tables, zero
/// construction), mapped to spans, served one token per pull. The
/// declaration order *is* the `K_*` index order — the differential
/// suites pin the mapping, spans and errors both, against the
/// handle's runtime tables.
pub struct BatchSource<'a> {
    input: &'a str,
    batch: Batch<'a>,
    i: usize,
}

impl<'a> BatchSource<'a> {
    /// A source that lexes its batch on the first pull.
    pub fn new(input: &'a str) -> Self {
        BatchSource { input, batch: Batch::Pending, i: 0 }
    }

    /// A source over an already-lexed batch — for callers that lexed
    /// the document once and want the walk (or several walks) over
    /// the same spans.
    pub fn from_spans(input: &'a str, spans: Vec<Spanned>) -> Self {
        let batch = Batch::Ready {
            kinds: spans.iter().map(|s| s.kind as u8).collect(),
            spans: spans
                .iter()
                .map(|s| (s.start as u32, (s.start + s.len) as u32))
                .collect(),
        };
        BatchSource { input, batch, i: 0 }
    }

    /// Lexes the batch on first use; afterwards a no-op.
    fn materialize(&mut self) {
        if matches!(self.batch, Batch::Pending) {
            self.batch = match emitted_batch(self.input) {
                Ok((spans, kinds)) => Batch::Ready { spans, kinds },
                Err(_) => Batch::Failed(Box::new(ScanTokSource::new(self.input))),
            };
        }
    }
}

impl<'a> TokSource<'a, Error> for BatchSource<'a> {
    fn next_tok(&mut self) -> Tok {
        self.materialize();
        let (spans, kinds) = match &mut self.batch {
            Batch::Ready { spans, kinds } => (spans, kinds),
            Batch::Failed(pull) => return pull.next_tok(),
            Batch::Pending => unreachable!("just materialized"),
        };
        match spans.get(self.i) {
            Some(&(start, end)) => {
                let kind = kinds[self.i];
                self.i += 1;
                Tok { kind, start, len: end - start }
            }
            None => Tok { kind: TK_END, start: 0, len: 0 },
        }
    }
    fn take_sticky(&mut self) -> Option<Error> {
        match &mut self.batch {
            Batch::Failed(pull) => pull.take_sticky(),
            _ => None,
        }
    }
    fn offset(&self) -> usize {
        match &self.batch {
            Batch::Ready { spans, .. } => spans
                .get(self.i)
                .map(|&(s, _)| s as usize)
                .unwrap_or(self.input.len()),
            Batch::Failed(pull) => pull.offset(),
            Batch::Pending => 0,
        }
    }
    fn text(&self, span: Spanned) -> &str {
        &self.input[span.start..span.start + span.len]
    }
    // The raw arrays (the batch fast path — the event cursor indexes
    // these directly; empty until the first pull materializes).
    fn pairs(&self) -> &[(u32, u32)] {
        match &self.batch {
            Batch::Ready { spans, .. } => spans,
            _ => &[],
        }
    }
    fn kinds(&self) -> &[u8] {
        match &self.batch {
            Batch::Ready { kinds, .. } => kinds,
            _ => &[],
        }
    }
    fn input(&self) -> &'a str {
        self.input
    }
    fn index(&self) -> usize {
        self.i
    }
    fn set_index(&mut self, i: usize) {
        self.i = i;
    }
    // The combined read — one match, both arrays (the event cursor's
    // fast path calls THIS, once per token).
    fn raw(&self) -> Option<(&[(u32, u32)], &[u8])> {
        match &self.batch {
            Batch::Ready { spans, kinds } => Some((spans, kinds)),
            _ => None,
        }
    }
}

/// The batch producer: the emitted scan, natively in the raw protocol's own arrays. An
/// input that ends inside modes keeps its tokens: the walk says which element was left
/// open, where the scan could only count them.
fn emitted_batch(input: &str) -> Result<(Vec<(u32, u32)>, Vec<u8>), ModedLexError> {
    crate::xmllex::structural_open(input).map(|(s, _)| (s.spans, s.kinds))
}
