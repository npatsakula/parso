//! What a CFG cannot say, in one place for the three paths that hold a
//! document to it: the two event walks as they go, and
//! [`XmlGrammar::validate`](crate::grammar::XmlGrammar::validate) over a
//! parse's reductions. End-tag name equality and attribute uniqueness
//! are context-sensitive; character references in range, a processing
//! instruction's target and the nesting limit are about values and
//! resources. Each is the walk's own rule, so the two paths accept one
//! language.
//!
//! The grammar path builds no tree, and no token stream either. The
//! grammar's `semantics;` emits a method per production, which the direct
//! LR walk runs as the production reduces, over the scanner's raw spans
//! and kinds; [`Checker`] implements them, folding a [`Summary`] per
//! nonterminal from its symbols' in document order, and keeps the names
//! apart from the values so the root can report a name fault anywhere
//! before a value or depth fault anywhere, as the two passes over the
//! tree once did. Nothing recurses: the fold's stacks are heap vectors,
//! so the document's depth is never the call stack's. Each method sees
//! its production's own symbols — a name where a rule reads one, a
//! payload's text where a check reads it — so no rule's shape is looked
//! up and no token is mapped at run time; a run of text, a comment, CDATA
//! and the DOCTYPE's tokens carry no finding, and their text is only
//! passed over.
//!
//! The grammar's positioned actions, where the event walks make an event
//! (`@opened`, `@dup`, `@start`, `@empty`, `@end`, `@run_text`,
//! `@run_entity`), are a method each here too, run where they reduce:
//! `@dup` pushes an attribute's name, `@opened` hands the tag's name and
//! its attributes' findings on, `@end` makes the pair's summary with its
//! end tag's name, and the run actions the run's. The others pass their
//! summaries on. What the root reports is what it did before the actions:
//! the fold's order is theirs. The values the fold stacks carry are kept
//! small where they are many: a summary is a finding, its values and a
//! place in the name buffer, and a pair's end tag's name rides beside its
//! summary, once per element.

use std::convert::Infallible;

use crate::Error;
use crate::events::{check_attr_value, expand_entity};
use crate::grammar::xml_grammar::semantics::{self, Span};
use crate::{ErrorKind, Expected, Found};

/// A processing instruction's target and data, from what stands between
/// `<?` and `?>`: `None` where there is no target.
pub(crate) fn pi_parts(body: &str) -> Option<(&str, &str)> {
    let (target, data) = match body.find(char::is_whitespace) {
        Some(i) => (&body[..i], body[i..].trim()),
        None => (body, ""),
    };
    (!target.is_empty()).then_some((target, data))
}

/// A processing instruction of no target.
pub(crate) fn no_pi_target() -> ErrorKind {
    ErrorKind::Syntax {
        expected: "a processing instruction's target".into(),
        found: "none".into(),
        contexts: Vec::new(),
    }
}

/// Elements nested past `limit`.
pub(crate) fn too_deep(limit: u32) -> ErrorKind {
    ErrorKind::Limit {
        what: "nesting",
        limit: limit as usize,
    }
}

/// An end tag that closes another element than the open one.
pub(crate) fn mismatched(open: &str, found: &str) -> ErrorKind {
    ErrorKind::Syntax {
        expected: Expected::Names(vec![format!("`</{open}>`").into()]),
        found: Found::Text(format!("</{found}>")),
        contexts: Vec::new(),
    }
}

/// How many of a tag's first names each name is looked for among as it
/// is read: a few, compared as they are, at no cost to a tag of few.
pub(crate) const FIRST: usize = 16;

/// Whether `name`, read after `before`, is one of the first [`FIRST`]
/// of them.
#[inline(always)]
pub(crate) fn among_first(before: &[crate::Attr<'_>], name: &str) -> bool {
    before[..before.len().min(FIRST)]
        .iter()
        .any(|a| a.name == name)
}

/// Of a tag of more than [`FIRST`] names, none of which is one of the
/// first before it, the first past them that is one past them before
/// it: looked for once the tag is read, by a set.
#[cold]
pub(crate) fn repeated_late<'n>(names: impl Iterator<Item = &'n str>) -> Option<(usize, &'n str)> {
    let mut seen = std::collections::HashSet::new();
    names
        .enumerate()
        .skip(FIRST)
        .find(|(_, name)| !seen.insert(*name))
}

/// An attribute named twice in one tag.
pub(crate) fn duplicate(name: &str) -> ErrorKind {
    ErrorKind::Duplicate {
        what: "attribute",
        name: name.to_string(),
        first: None,
    }
}

/// The walk's finding over a tag's names in order, as the walks read
/// them: the first name that is one of the first names before it, or
/// else, of a tag of more than [`FIRST`] names, the first past those
/// that is one past them before it. Which name, and the two lookings
/// are the walks' order too: a name among the first sixteen is found
/// over the whole tag before the set looks at the rest.
fn duplicate_finding<'n>(names: &[&'n str]) -> Option<&'n str> {
    for (i, name) in names.iter().enumerate() {
        if names[..i.min(FIRST)].contains(name) {
            return Some(name);
        }
    }
    if names.len() > FIRST {
        repeated_late(names.iter().copied()).map(|(_, name)| name)
    } else {
        None
    }
}

/// The walk's finding without its offset, which the reductions can't give.
fn contract(e: Error) -> Error {
    Error::new(e.kind().clone())
}

/// An entity token's own finding: a reference that names no character.
fn entity_finding(text: &str) -> Option<Error> {
    expand_entity(text, 0).err().map(contract)
}

/// An attribute value's own finding: a reference in it that names no
/// character. The value's text is read as it stands, quotes included.
fn attr_finding(text: &str) -> Option<Error> {
    check_attr_value(text, 0).err().map(contract)
}

/// A processing instruction's own finding: no target.
fn pi_finding(text: &str) -> Option<Error> {
    pi_parts(&text[2..text.len() - 2]).is_none().then(|| Error::new(no_pi_target()))
}

/// The grammar path's checks, as the grammar's semantics: a method per
/// production, run by the direct LR walk as the production reduces, each
/// folding its symbols' summaries in document order. A production's
/// method sees its own symbols — a name where a rule reads one, a
/// token's text where a check reads it — so no rule's shape is looked
/// up at run time and no token of the facade is built. The findings ride
/// in the summaries and the root settles them ([`Checker::finish`]); a
/// method never refuses.
pub(crate) struct Checker<'i> {
    max_depth: u32,
    depth: u32,
    names: Vec<&'i str>,
    opened: Option<(&'i str, Option<Error>)>,
    stack: Vec<(&'i str, Option<Error>, Option<Error>)>,
    root_name_err: Option<Error>,
    val_err: Option<Error>,
}

impl<'i> Checker<'i> {
    pub(crate) fn new(max_depth: u32) -> Self {
        Checker {
            max_depth,
            depth: 0,
            names: Vec::new(),
            opened: None,
            stack: Vec::new(),
            root_name_err: None,
            val_err: None,
        }
    }

    /// The verdict over the whole parse: every name finding first, then
    /// the first value or depth finding.
    pub(crate) fn finish(&self, _root: ()) -> Result<(), Error> {
        self.root_name_err
            .clone()
            .or_else(|| self.val_err.clone())
            .map_or(Ok(()), Err)
    }

    fn record_name(&mut self, err: Option<Error>) {
        if err.is_none() {
            return;
        }
        let target = match self.stack.last_mut() {
            Some(frame) => &mut frame.2,
            None => &mut self.root_name_err,
        };
        if target.is_none() {
            *target = err;
        }
    }

    fn record_val(&mut self, err: Option<Error>) {
        if self.val_err.is_none() {
            self.val_err = err;
        }
    }
}

impl<'i> semantics::Semantics<'i> for Checker<'i> {
    type Error = Infallible;
    type Document = ();
    type Mitem = ();
    type Opened = ();
    type Start = ();
    type Empty = ();
    type End = ();
    type Attr = ();
    type Dup = ();
    type Value = ();
    type More = ();
    type RunText = ();
    type RunEntity = ();
    type Markup = ();

    fn document_document(&mut self, _span: Span) -> Result<(), Infallible> {
        Ok(())
    }

    fn mitem_comment(&mut self, _span: Span, _text: &str) -> Result<(), Infallible> {
        Ok(())
    }

    fn mitem_pi(&mut self, _span: Span, text: &str) -> Result<(), Infallible> {
        self.record_val(pi_finding(text));
        Ok(())
    }

    fn opened(&mut self, _span: Span, name: &'i str) -> Result<(), Infallible> {
        let dup = duplicate_finding(&self.names).map(|n| Error::new(duplicate(n)));
        self.names.clear();
        self.opened = Some((name, dup));
        Ok(())
    }

    fn start(&mut self, _span: Span) -> Result<(), Infallible> {
        let (name, dup) = self.opened.take().expect("`@start` follows `@opened`");
        self.depth += 1;
        if self.depth > self.max_depth {
            self.record_val(Some(Error::new(too_deep(self.max_depth))));
        }
        self.stack.push((name, dup, None));
        Ok(())
    }

    fn empty(&mut self, _span: Span) -> Result<(), Infallible> {
        let (_, dup) = self.opened.take().expect("`@empty` follows `@opened`");
        self.record_name(dup);
        Ok(())
    }

    fn end(&mut self, _span: Span, _start: (), end_name: &'i str) -> Result<(), Infallible> {
        let (open, dup, child_err) = self.stack.pop().expect("an end tag closes an open element");
        self.depth -= 1;
        let mismatch = (open != end_name).then(|| Error::new(mismatched(open, end_name)));
        self.record_name(dup.or(mismatch).or(child_err));
        Ok(())
    }

    fn dup(&mut self, _span: Span, name: &'i str) -> Result<(), Infallible> {
        self.names.push(name);
        Ok(())
    }

    fn attr_attr(&mut self, _span: Span, _name: (), _value: ()) -> Result<(), Infallible> {
        Ok(())
    }

    fn value_dq(&mut self, _span: Span, text: &str) -> Result<(), Infallible> {
        self.record_val(attr_finding(text));
        Ok(())
    }

    fn value_sq(&mut self, _span: Span, text: &str) -> Result<(), Infallible> {
        self.record_val(attr_finding(text));
        Ok(())
    }

    fn more_nil(&mut self, _span: Span) -> Result<(), Infallible> {
        Ok(())
    }

    fn more_text(&mut self, _span: Span, _text: &str, _more: ()) -> Result<(), Infallible> {
        Ok(())
    }

    fn more_entity(&mut self, _span: Span, text: &str, _more: ()) -> Result<(), Infallible> {
        self.record_val(entity_finding(text));
        Ok(())
    }

    fn run_text(&mut self, _span: Span, _text: &str, _more: ()) -> Result<(), Infallible> {
        Ok(())
    }

    fn run_entity(&mut self, _span: Span, text: &str, _more: ()) -> Result<(), Infallible> {
        self.record_val(entity_finding(text));
        Ok(())
    }

    fn markup_elem(&mut self, _span: Span) -> Result<(), Infallible> {
        Ok(())
    }

    fn markup_comment(&mut self, _span: Span, _text: &str) -> Result<(), Infallible> {
        Ok(())
    }

    fn markup_cdata(&mut self, _span: Span, _text: &str) -> Result<(), Infallible> {
        Ok(())
    }

    fn markup_pi(&mut self, _span: Span, text: &str) -> Result<(), Infallible> {
        self.record_val(pi_finding(text));
        Ok(())
    }
}
