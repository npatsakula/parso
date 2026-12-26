//! The lazy mask source, xml binding (feature `simd`): the tier
//! machinery lives in `parso_core::mask_source`; this file binds it
//! to xml's scanner. The licensing story is the interesting part:
//! **xml holds no mask license** — `AttrDq`/`AttrSq` bodies exclude
//! `<`, `>`, `&` (a mask span would cross bytes the scanner rejects
//! at scan), and `Comment`/`Cdata`/`PI` have multi-byte openers with
//! derived bodies — so the parity tier is vacuous here and the mask
//! source degenerates to the pure-structural marks (`=`, `>` — the
//! bytes xml's facts prove single-token) over the compiled core.
//! Instantiated anyway: the tier is data-driven, costs nothing to
//! hold, and the receipt (BENCHMARKS.md) records what the degenerate
//! tier measures against the scan core — the simd ladder's xml
//! anti-result predicts a wash.

use crate::{Error, Spanned};
use parso_core::mask_source::MaskSource as CoreMask;
use parso_core::simd_bridge::BridgeFacts;
use parso_core::source::{Tok, TokSource};
use std::sync::OnceLock;

/// The grammar's baked scanner (the compiled one-token core).
use crate::xmllex::XmlLex as Sc;

/// The bridge facts, built once per process from the DSL description
/// (`lexer!` emits `__parso_facts` for exactly this).
static FACTS: OnceLock<Option<BridgeFacts>> = OnceLock::new();

fn facts() -> Option<&'static BridgeFacts> {
    FACTS
        .get_or_init(|| crate::xmllex::__parso_facts())
        .as_ref()
}

/// The lazy mask source: classify once, pull from the masks (the
/// license decides how much the masks can say — see the module doc).
pub struct MaskSource<'a> {
    core: CoreMask<'a, Sc>,
}

impl<'a> MaskSource<'a> {
    pub fn new(input: &'a str) -> Result<Self, Error> {
        let Some(f) = facts() else {
            // the byte compilation hit its cap — the facts-side DFAs
            // grew past the limit; the scan core is the fallback tier
            return Err(Error::custom(
                "mask source unavailable for this grammar",
            ));
        };
        Ok(MaskSource { core: CoreMask::new(input, f) })
    }

    /// The token count (walking the stream — the stage benches' unit).
    pub fn count(&mut self) -> usize {
        self.core.count()
    }
}

impl<'a> TokSource<'a, Error> for MaskSource<'a> {
    fn next_tok(&mut self) -> Tok {
        self.core.next_tok()
    }
    fn take_sticky(&mut self) -> Option<Error> {
        self.core.take_sticky().map(Error::from_lex)
    }
    fn clear_sticky(&mut self) {
        self.core.clear_sticky();
    }
    fn offset(&self) -> usize {
        self.core.offset()
    }
    fn text(&self, span: Spanned) -> &str {
        self.core.text(span)
    }
    // No raw arrays (the pull tier); no maintained path (xml's errors
    // carry byte offsets, not paths — the trait's no-op defaults).
    fn pairs(&self) -> &[(u32, u32)] {
        &[]
    }
    fn kinds(&self) -> &[u8] {
        &[]
    }
    fn input(&self) -> &'a str {
        self.core.input()
    }
    fn index(&self) -> usize {
        self.core.index()
    }
    fn set_index(&mut self, i: usize) {
        self.core.set_index(i);
    }
}
