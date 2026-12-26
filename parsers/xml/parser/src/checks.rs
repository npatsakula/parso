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
    /// The names of the attributes read so far, in order: each attribute
    /// reduces as its value is read. A tag is reduced only once all it
    /// holds is, so an outer tag's names stand in the buffer while the
    /// inner tags' are pushed after them; each tag's `attrs` says where
    /// its own begin, and the tag reads that far and cuts back to it.
    names: Vec<&'i str>,
}

impl<'i> Checker<'i> {
    pub(crate) fn new(max_depth: u32) -> Self {
        Checker { max_depth, names: Vec::new() }
    }

    /// The verdict over the whole parse: every name finding first, then
    /// the first value or depth finding.
    pub(crate) fn finish(&self, root: Summary) -> Result<(), Error> {
        match root.name {
            Some(name) => Err(name),
            None => root.values.check(0, self.max_depth),
        }
    }

    /// A summary holding a payload token's own finding, and nothing else.
    fn finding(&self, first: Option<Error>) -> Summary {
        Summary { values: Values { first, ..Values::default() }, ..Summary::default() }
    }
}

impl<'i> semantics::Semantics<'i> for Checker<'i> {
    /// A method never refuses: a finding is a summary's to carry.
    type Error = Infallible;
    type Document = Summary;
    type Prolog = Summary;
    type Misc = Summary;
    type Mitem = Summary;
    type Doctype = Summary;
    type Docitems = Summary;
    type Docitem = Summary;
    type Subitems = Summary;
    type Subitem = Summary;
    type Element = Summary;
    type Child = Summary;
    type Tag = Summary;
    /// What `@opened` hands `tag`: the tag's name, where its names begin in
    /// the buffer, and its attributes' value findings. The duplicate finding
    /// and the cut-back wait for `tag_tag`, once the element is read: its
    /// nested tags have cut back their own names by then, so the buffer
    /// from `names_from` on is exactly this tag's.
    type Opened = (&'i str, u32, Values);
    /// A pair's summary and its end tag's name, which no other summary carries.
    type Close = Closed<'i>;
    /// `@start` and `@empty` say only that the tag is one kind or the other; the
    /// checks have nothing to do there.
    type Start = ();
    type Empty = ();
    /// What `@end` hands `close`: the pair's summary, the contents' findings
    /// within one more open element, and the end tag's name.
    type End = Closed<'i>;
    type Attrs = Summary;
    type Attr = Summary;
    /// What `@dup` hands `attr`: where the tag's names begin in the buffer,
    /// the name pushed there as it is read.
    type Dup = u32;
    type Value = Summary;
    type Content = Summary;
    type After = Summary;
    type More = Summary;
    /// What `@run_text` and `@run_entity` hand `content`: the run's findings,
    /// which the entity pieces carry and the text pieces don't.
    type RunText = Summary;
    type RunEntity = Summary;
    type Markup = Summary;

    // rule document { misc prolog element misc = "document" }
    fn document_document(
        &mut self,
        _span: Span,
        misc: Summary,
        prolog: Summary,
        element: Summary,
        rest: Summary,
    ) -> Result<Summary, Infallible> {
        Ok(misc.before(prolog.before(element.before(rest))))
    }

    // rule prolog { = "none", doctype misc = "doctyped" }
    fn prolog_none(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn prolog_doctyped(
        &mut self,
        _span: Span,
        doctype: Summary,
        misc: Summary,
    ) -> Result<Summary, Infallible> {
        Ok(doctype.before(misc))
    }

    // rule misc { = "nil", mitem misc = "cons" }
    fn misc_nil(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn misc_cons(&mut self, _span: Span, mitem: Summary, misc: Summary) -> Result<Summary, Infallible> {
        Ok(mitem.before(misc))
    }

    // rule mitem { TopComment = "comment", TopPI = "pi" }
    fn mitem_comment(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn mitem_pi(&mut self, _span: Span, text: &str) -> Result<Summary, Infallible> {
        Ok(self.finding(pi_finding(text)))
    }

    // rule doctype { 'D' docitems '!' = "doctype" }
    fn doctype_doctype(&mut self, _span: Span, docitems: Summary) -> Result<Summary, Infallible> {
        Ok(docitems)
    }

    // rule docitems { = "nil", docitem docitems = "cons" }
    fn docitems_nil(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn docitems_cons(&mut self, _span: Span, docitem: Summary, docitems: Summary) -> Result<Summary, Infallible> {
        Ok(docitem.before(docitems))
    }

    // rule docitem { DocText = "text", DocDq = "dq", DocSq = "sq", '[' subitems ']' = "subset" }
    fn docitem_text(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn docitem_dq(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn docitem_sq(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn docitem_subset(&mut self, _span: Span, subitems: Summary) -> Result<Summary, Infallible> {
        Ok(subitems)
    }

    // rule subitems { = "nil", subitem subitems = "cons" }
    fn subitems_nil(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitems_cons(&mut self, _span: Span, subitem: Summary, subitems: Summary) -> Result<Summary, Infallible> {
        Ok(subitem.before(subitems))
    }

    // rule subitem { SubText = "text", 'g' = "gt", SubDq = "dq", SubSq = "sq",
    //                 SubComment = "comment", SubPI = "pi", 'e' = "entity",
    //                 'l' = "element", 't' = "attlist", 'n' = "notation" }
    fn subitem_text(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_gt(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_dq(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_sq(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_comment(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_pi(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_entity(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_element(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_attlist(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn subitem_notation(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    // rule element { '<' tag = "root" }
    fn element_root(&mut self, _span: Span, tag: Summary) -> Result<Summary, Infallible> {
        Ok(tag)
    }

    // rule child { '(' tag = "child" }
    fn child_child(&mut self, _span: Span, tag: Summary) -> Result<Summary, Infallible> {
        Ok(tag)
    }

    // rule tag { Name attrs @opened close = "tag" }
    // `@opened` runs once `Name attrs` is complete, on the `>` or `/>`
    // after it, and hands the tag's name and its attributes' findings on
    // to `tag_tag`, which runs once the element is read: the tag's
    // duplicate attributes are found there, over all its names as the walk
    // finds them once the tag is read, and the names are cut back from the
    // buffer there, each nested tag's own cut back by its own `tag_tag`.
    fn opened(&mut self, _span: Span, name: &'i str, attrs: Summary) -> Result<(&'i str, u32, Values), Infallible> {
        Ok((name, attrs.names_from, attrs.values))
    }

    fn tag_tag(&mut self, _span: Span, opened: (&'i str, u32, Values), close: Closed<'i>) -> Result<Summary, Infallible> {
        // The walk's order within a tag: its duplicate attributes, then
        // its end tag, then its contents.
        let (name, names_from, values) = opened;
        let names_from = names_from as usize;
        let duplicate = duplicate_finding(&self.names[names_from..])
            .map(|n| Error::new(duplicate(n)));
        self.names.truncate(names_from);
        let mismatch = close
            .end_name
            .filter(|b| *b != name)
            .map(|b| Error::new(mismatched(name, b)));
        let mut tag = Summary::default();
        tag.name = duplicate.or(mismatch).or(close.summary.name);
        tag.values = values.before(close.summary.values);
        Ok(tag)
    }

    // rule close { '>' @start content '\\' EndName ')' @end = "pair", '?' @empty = "empty" }
    fn start(&mut self, _span: Span) -> Result<(), Infallible> {
        Ok(())
    }

    fn empty(&mut self, _span: Span) -> Result<(), Infallible> {
        Ok(())
    }

    /// `@end` runs once the end tag's `>` is read: the pair's summary,
    /// its contents' findings within one more open element.
    fn end(&mut self, _span: Span, _start: (), content: Summary, end_name: &'i str) -> Result<Closed<'i>, Infallible> {
        let mut pair = Summary::default();
        pair.name = content.name;
        pair.values = content.values.opened();
        Ok(Closed { summary: pair, end_name: Some(end_name) })
    }

    fn close_pair(&mut self, _span: Span, end: Closed<'i>) -> Result<Closed<'i>, Infallible> {
        Ok(end)
    }

    fn close_empty(&mut self, _span: Span, _empty: ()) -> Result<Closed<'i>, Infallible> {
        Ok(Closed { summary: Summary::default(), end_name: None })
    }

    // rule attrs { = "nil", attr attrs = "cons" }
    fn attrs_nil(&mut self, _span: Span) -> Result<Summary, Infallible> {
        // An empty list's names begin where the buffer ends.
        let mut nil = Summary::default();
        nil.names_from = self.names.len() as u32;
        Ok(nil)
    }

    fn attrs_cons(&mut self, _span: Span, attr: Summary, attrs: Summary) -> Result<Summary, Infallible> {
        Ok(attr.before(attrs))
    }

    // rule attr { Name @dup '=' value = "attr" }
    /// `@dup` runs on the `=` after the name: the name is the buffer's
    /// from there, and says where its tag's names begin. The walk looks
    /// for a duplicate at the name, before the value is read; here the
    /// finding waits for `@opened`, which finds every duplicate over the
    /// whole tag, names before values as the root settles them.
    fn dup(&mut self, _span: Span, name: &'i str) -> Result<u32, Infallible> {
        let names_from = self.names.len() as u32;
        self.names.push(name);
        Ok(names_from)
    }

    fn attr_attr(&mut self, _span: Span, names_from: u32, value: Summary) -> Result<Summary, Infallible> {
        // The attribute's summary is its value's, and says where its
        // tag's names begin.
        let mut attr = value;
        attr.names_from = names_from;
        Ok(attr)
    }

    // rule value { AttrDq = "dq", AttrSq = "sq" }
    fn value_dq(&mut self, _span: Span, text: &str) -> Result<Summary, Infallible> {
        Ok(self.finding(attr_finding(text)))
    }

    fn value_sq(&mut self, _span: Span, text: &str) -> Result<Summary, Infallible> {
        Ok(self.finding(attr_finding(text)))
    }

    // rule content { = "nil", Text more @run_text after = "text", Entity more @run_entity after = "entity",
    //                markup content = "markup" }
    fn content_nil(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn content_text(&mut self, _span: Span, run: Summary, after: Summary) -> Result<Summary, Infallible> {
        Ok(run.before(after))
    }

    fn content_entity(&mut self, _span: Span, run: Summary, after: Summary) -> Result<Summary, Infallible> {
        Ok(run.before(after))
    }

    fn content_markup(&mut self, _span: Span, markup: Summary, content: Summary) -> Result<Summary, Infallible> {
        Ok(markup.before(content))
    }

    // rule after { = "nil", markup content = "markup" }
    fn after_nil(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn after_markup(&mut self, _span: Span, markup: Summary, content: Summary) -> Result<Summary, Infallible> {
        Ok(markup.before(content))
    }

    // rule more { = "nil", Text more = "text", Entity more = "entity" }
    fn more_nil(&mut self, _span: Span) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn more_text(&mut self, _span: Span, _text: &str, more: Summary) -> Result<Summary, Infallible> {
        Ok(more)
    }

    fn more_entity(&mut self, _span: Span, text: &str, more: Summary) -> Result<Summary, Infallible> {
        Ok(self.finding(entity_finding(text)).before(more))
    }

    /// `@run_text` runs once the run is whole: its pieces' findings, which
    /// the entity pieces carry.
    fn run_text(&mut self, _span: Span, _text: &str, more: Summary) -> Result<Summary, Infallible> {
        Ok(more)
    }

    /// `@run_entity` runs once the run is whole: its first piece's finding,
    /// a reference that names no character, then its pieces'.
    fn run_entity(&mut self, _span: Span, text: &str, more: Summary) -> Result<Summary, Infallible> {
        Ok(self.finding(entity_finding(text)).before(more))
    }

    // rule markup { child = "elem", Comment = "comment", Cdata = "cdata", PI = "pi" }
    fn markup_elem(&mut self, _span: Span, child: Summary) -> Result<Summary, Infallible> {
        Ok(child)
    }

    fn markup_comment(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn markup_cdata(&mut self, _span: Span, _text: &str) -> Result<Summary, Infallible> {
        Ok(Summary::default())
    }

    fn markup_pi(&mut self, _span: Span, text: &str) -> Result<Summary, Infallible> {
        Ok(self.finding(pi_finding(text)))
    }
}

/// A subtree's value and depth findings in document order. Depth is
/// relative to the subtree, since a subtree is reduced before the
/// elements around it are: `open` is how many elements the deepest
/// close within it sits under, `open_before` the deepest close before
/// the first value finding. Every depth finding is the same refusal,
/// so which element trips the limit is a count and not an error, and
/// the root settles it against the depth around the document.
#[derive(Default)]
pub(crate) struct Values {
    first: Option<Error>,
    open: u32,
    open_before: u32,
}

impl Values {
    /// This sequence, then `next`.
    fn before(self, next: Values) -> Values {
        let open_before = if self.first.is_some() {
            self.open_before
        } else {
            self.open.max(next.open_before)
        };
        Values {
            first: self.first.or(next.first),
            open: self.open.max(next.open),
            open_before,
        }
    }

    /// The same within one more open element: the pair's own close
    /// comes first in document order, before what it holds.
    fn opened(self) -> Values {
        Values {
            first: self.first,
            open: self.open.saturating_add(1),
            open_before: self.open_before.saturating_add(1),
        }
    }

    /// The verdict at `depth` open elements around the subtree.
    fn check(self, depth: u32, max_depth: u32) -> Result<(), Error> {
        if self
            .open_before
            .checked_add(depth)
            .map_or(true, |open| open > max_depth)
        {
            return Err(Error::new(too_deep(max_depth)));
        }
        self.first.map_or(Ok(()), Err)
    }
}

/// What one nonterminal holds of the checks: its first name finding in
/// document order, its values, and for an `attrs`, where its tag's names
/// begin in the checker's buffer. Most nonterminals carry nothing; the
/// fold reads an empty summary as no finding. A pair's end tag's name is
/// not here but beside its summary ([`Closed`]): one value per element
/// and no other summary's to carry, so every summary on the fold's stacks
/// is the smaller for it.
#[derive(Default)]
pub(crate) struct Summary {
    name: Option<Error>,
    values: Values,
    names_from: u32,
}

/// A close's value: the pair's summary and the name in its end tag, which
/// `tag` holds the start tag's name against; an empty element's has none.
pub(crate) struct Closed<'a> {
    summary: Summary,
    end_name: Option<&'a str>,
}

impl Summary {
    /// This nonterminal's findings, then the next one's in document order.
    /// A list's names begin where its head's do.
    fn before(self, next: Summary) -> Summary {
        Summary {
            names_from: self.names_from,
            name: self.name.or(next.name),
            values: self.values.before(next.values),
        }
    }
}
