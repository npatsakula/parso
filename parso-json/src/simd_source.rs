//! The lazy mask source, json binding (feature `simd`): the
//! grammar-agnostic tier machinery — `classify_sets` once, the three
//! licensed tiers, the parity walk — lives in
//! `parso_core::mask_source` now; this file binds it to json (the
//! crate's `__parso_facts` cache, the error mapping at the sticky
//! boundary, the maintained path) and nothing else. The contract
//! decision travels with the core (simdjson's, feature-gated):
//! string bodies are validated when *read*, not when scanned — pinned
//! by `tests/typed.rs`'s mask module (same streams, same trap errors,
//! and the read-time validation surface itself asserted).

use crate::fused::PathFrames;
use crate::typed::{Tok, TokSource};
use crate::{Error, Spanned};

/// The grammar's baked scanner (the compiled one-token core).
use crate::jsontoken::JsonToken as Sc;
use parso_core::mask_source::MaskSource as CoreMask;
use parso_core::simd_bridge::BridgeFacts;
use std::sync::OnceLock;

/// The bridge facts, built once per process from the DSL description
/// (`lexer!` emits `__parso_facts` for exactly this).
static FACTS: OnceLock<Option<BridgeFacts>> = OnceLock::new();

fn facts() -> Option<&'static BridgeFacts> {
    FACTS
        .get_or_init(|| crate::jsontoken::__parso_facts())
        .as_ref()
}

/// The lazy mask source: classify once, pull from the masks. The same
/// interface the other sources serve; the maintained path rides
/// [`PathFrames`] (the fused source's hooks).
pub struct MaskSource<'a> {
    core: CoreMask<'a, Sc>,
    path: PathFrames,
}

impl<'a> MaskSource<'a> {
    pub fn new(input: &'a str) -> Result<Self, Error> {
        let Some(f) = facts() else {
            // the byte compilation hit its cap — unreachable for json
            return Err(Error::custom(
                "mask source unavailable for this grammar",
            ));
        };
        Ok(MaskSource {
            core: CoreMask::new(input, f),
            path: PathFrames::new(),
        })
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
    fn frame_mark(&self) -> usize {
        self.path.mark()
    }
    fn frame_truncate(&mut self, len: usize) {
        self.path.truncate(len);
    }
    fn offset(&self) -> usize {
        self.core.offset()
    }
    fn text(&self, span: Spanned) -> &str {
        self.core.text(span)
    }
    // No raw arrays (the pull tier; the driver tier never calls).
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
    fn push_frame(&mut self, key: &'static str) {
        let _ = self.path.push(key, self.core.offset());
    }
    fn pop_frame(&mut self) {
        self.path.pop();
    }
    fn set_frame_key(&mut self, key: &'static str) {
        self.path.set_key(key);
    }
    fn bump_frame(&mut self) {
        self.path.bump();
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        // The maintained stack IS the path (errors happen at the
        // walk's current frames).
        let _ = at;
        self.path
            .frames()
            .iter()
            .map(|f| (f.key.as_str().to_owned(), f.index))
            .collect()
    }
}
