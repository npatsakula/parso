//! The token tier beneath the events (json's source ladder, the xml
//! instantiation): the pull protocol over xml's tokens, so the event
//! walk is generic over WHERE tokens come from instead of owning one
//! producer. Two instantiations today:
//!
//! * [`BatchSource`] — the resident classic: the emitted scanner's
//!   whole-document batch, lexed on the first pull (the receipts'
//!   winner for full walks — "interleaving scanner branches with the
//!   walk thrashes locality, batch beats interleaved");
//! * [`ScanTokSource`] — the compiled pull core
//!   (`parso_core::source::ScanSource<XmlLex>`): one `scan_one` per
//!   token, zero allocation, tokens materializing exactly when the
//!   walk asks — the early-exit tier (a batch lexes the whole
//!   document even when the consumer stops at the first match; pulls
//!   stop when the walk stops).
//!
//! Both serve the same [`TokSource`] contract: `TK_END` + sticky
//! error, spans and verdicts identical to the emitted scanner —
//! pinned by the token-tier differential in `tests/xml.rs`.

use crate::{Error, Spanned};
use parso_core::scanner::Scanner;
use parso_core::source::{Tok, TokSource, TK_END};

/// The grammar's baked scanner (the compiled one-token core).
use crate::xmllex::XmlLex as Sc;

/// The xml binding of the compiled pull core — `ScanSource` over the
/// emitted `XmlLex` tables, the error mapped at the sticky boundary.
pub type ScanTokSource<'a> = parso_core::source::ScanSource<'a, Sc>;

/// The offset contract the event cursor's `byte_offset` rides: the
/// NEXT token's start (ws skipped — what the next pull would skip),
/// or the end of input. Batch and pull sources must agree on it.
impl<'a> TokSource<'a, Error> for ScanTokSource<'a> {
    #[inline]
    fn next_tok(&mut self) -> Tok {
        parso_core::source::ScanSource::next_tok(self)
    }
    fn take_sticky(&mut self) -> Option<Error> {
        parso_core::source::ScanSource::take_sticky(self)
            .map(Error::from_lex)
    }
    fn clear_sticky(&mut self) {
        parso_core::source::ScanSource::clear_sticky(self);
    }
    fn offset(&self) -> usize {
        let b = self.input().as_bytes();
        let mut p = parso_core::source::ScanSource::offset(self);
        while p < b.len() && Sc::is_ws(b[p]) {
            p += 1;
        }
        p
    }
    fn text(&self, span: Spanned) -> &str {
        parso_core::source::ScanSource::text(self, span)
    }
    fn pairs(&self) -> &[(u32, u32)] {
        &[]
    }
    fn kinds(&self) -> &[u8] {
        &[]
    }
    fn input(&self) -> &'a str {
        parso_core::source::ScanSource::input(self)
    }
    fn index(&self) -> usize {
        parso_core::source::ScanSource::index(self)
    }
    fn set_index(&mut self, i: usize) {
        parso_core::source::ScanSource::set_index(self, i);
    }
}

/// The token batch: lexed whole on the first pull, so construction
/// stays infallible and lexing failures replay byte-exact from
/// [`BatchSource::next_tok`] (the sticky protocol's idempotent
/// `take_sticky`) instead of surfacing at construction. Stored in the
/// raw protocol's own format — parallel `(start, end)` pairs and
/// kinds — so the raw fast path (`pairs`/`kinds`) indexes what is
/// already there, no conversion.
enum Batch {
    /// Not yet materialized.
    Pending,
    /// The batch lex failed; the error replays on every pull.
    Failed(Error),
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
    batch: Batch,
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

    /// Lexes the batch on first use; afterwards a no-op check.
    fn materialize(&mut self) -> Result<(), Error> {
        if matches!(self.batch, Batch::Pending) {
            self.batch = match emitted_batch(self.input) {
                Ok((spans, kinds)) => Batch::Ready { spans, kinds },
                Err(e) => Batch::Failed(e),
            };
        }
        match &self.batch {
            Batch::Ready { .. } => Ok(()),
            Batch::Failed(e) => Err(e.clone()),
            Batch::Pending => unreachable!("just materialized"),
        }
    }
}

impl<'a> TokSource<'a, Error> for BatchSource<'a> {
    fn next_tok(&mut self) -> Tok {
        if self.materialize().is_err() {
            // the failed lex replays through the sticky channel
            return Tok { kind: TK_END, start: 0, len: 0 };
        }
        let Batch::Ready { spans, kinds } = &self.batch else {
            unreachable!("materialize checked")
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
        match &self.batch {
            Batch::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }
    fn offset(&self) -> usize {
        match &self.batch {
            Batch::Ready { spans, .. } => spans
                .get(self.i)
                .map(|&(s, _)| s as usize)
                .unwrap_or(self.input.len()),
            _ => 0,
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

/// The batch producer: the emitted scanner (baked tables, zero
/// construction), in the raw protocol's own arrays.
fn emitted_batch(input: &str) -> Result<(Vec<(u32, u32)>, Vec<u8>), Error> {
    crate::xmllex::lex(input)
        .map(|v| {
            let mut spans = Vec::with_capacity(v.len());
            let mut kinds = Vec::with_capacity(v.len());
            for (k, r) in v {
                kinds.push(k.kind_index());
                spans.push((r.start as u32, r.end as u32));
            }
            (spans, kinds)
        })
        .map_err(Error::from_lex)
}

