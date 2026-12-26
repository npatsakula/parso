//! What a token means where the document stands, asked of the grammar.
//!
//! Both event walks, the one over a batch and the one over windows, read
//! a token and have to know what it begins. Neither decides: every answer
//! here is a `choose_*` that `grammar!` emitted from the parse plan of
//! [`xml_grammar`](crate::xml_grammar), so a token the grammar doesn't
//! allow somewhere is refused there by both walks, and a production added
//! to the grammar is a compile error here until it has an arm.
//!
//! What stays with the walks is the order a production is read in (a name
//! after `<`, `=` after an attribute's name, a name and `>` after `</`),
//! and what no grammar says: names that match, attributes that don't
//! repeat, references in range, the nesting limit ([`crate::checks`]).

use crate::xml_grammar::{self as g, Prod};
use crate::xmllex;

/// Where in `document` the walk stands between two events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Before the document element, no DOCTYPE yet.
    Prolog,
    /// Before the document element, after a DOCTYPE.
    Doctyped,
    /// Inside an element's content.
    Inside,
    /// After the document element.
    Epilog,
}

/// What a token begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    Start,
    End,
    Run,
    Comment,
    Cdata,
    Pi,
    Doctype,
}

/// The token of `kind` at `place`: what it begins, or `None` where the
/// grammar has no production for it there.
#[inline(always)]
pub(crate) fn next(place: Place, kind: u8) -> Option<Next> {
    if place == Place::Inside {
        return match g::choose_content(kind)? {
            Prod::nil => Some(Next::End),
            Prod::text | Prod::entity => Some(Next::Run),
            _ => markup(kind),
        };
    }
    // Outside the element everything is `misc`, and where `misc` ends is
    // the prolog's to say before the element and nobody's after it.
    match g::choose_misc(kind)? {
        Prod::cons => match g::choose_mitem(kind)? {
            Prod::comment => Some(Next::Comment),
            _ => Some(Next::Pi),
        },
        _ => match place {
            Place::Prolog => match g::choose_prolog(kind)? {
                Prod::doctyped => Some(Next::Doctype),
                _ => Some(Next::Start),
            },
            Place::Doctyped => g::choose_element(kind).map(|_| Next::Start),
            Place::Epilog | Place::Inside => None,
        },
    }
}

#[inline(always)]
fn markup(kind: u8) -> Option<Next> {
    Some(match g::choose_markup(kind)? {
        Prod::elem => Next::Start,
        Prod::comment => Next::Comment,
        Prod::cdata => Next::Cdata,
        _ => Next::Pi,
    })
}

/// What a token after a tag's name is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InTag {
    Attr,
    Enter,
    Empty,
}

/// The token of `kind` after a tag's name or one of its attributes.
#[inline(always)]
pub(crate) fn in_tag(kind: u8) -> Option<InTag> {
    match g::choose_attrs(kind)? {
        Prod::cons => Some(InTag::Attr),
        _ => match g::choose_close(kind)? {
            Prod::pair => Some(InTag::Enter),
            _ => Some(InTag::Empty),
        },
    }
}

/// Whether a token of `kind` is an attribute's value.
#[inline(always)]
pub(crate) fn is_value(kind: u8) -> bool {
    g::choose_value(kind).is_some()
}

/// Whether a token of `kind` carries a text run on.
#[inline(always)]
pub(crate) fn run_goes_on(kind: u8) -> bool {
    matches!(g::choose_more(kind), Some(Prod::text | Prod::entity))
}

/// Whether a piece of a run is a reference, to decode, and not text.
#[inline(always)]
pub(crate) fn is_entity(kind: u8) -> bool {
    g::choose_more(kind) == Some(Prod::entity)
}

/// What a tag wanted where an attribute, `>` or `/>` didn't come.
pub(crate) fn tag_words() -> &'static str {
    g::choose_attrs_expected_text()
}

/// What an attribute wanted after its `=`.
pub(crate) fn value_words() -> &'static str {
    g::choose_value_expected_text()
}

/// The message for a token [`next`] refused. A DOCTYPE and a second
/// element are named for what they are; anything else is shown.
pub(crate) fn refused(place: Place, kind: u8, text: &str) -> String {
    let found = format!("found `{}`", text.escape_debug());
    match place {
        Place::Inside => format!("expected text or '<', {found}"),
        Place::Doctyped if kind == xmllex::K_DocOpen => "a second DOCTYPE".to_string(),
        Place::Prolog | Place::Doctyped => format!("expected an element, {found}"),
        Place::Epilog if kind == xmllex::K_DocOpen => "a DOCTYPE after the document element".to_string(),
        Place::Epilog if kind == xmllex::K_Open => "content after the document element".to_string(),
        Place::Epilog => format!("content after the document element, {found}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xmllex::*;

    /// Every kind at every place, written out: the table both walks run on.
    #[test]
    #[allow(non_upper_case_globals)]
    fn every_kind_at_every_place() {
        let all = [
            K_Open, K_TopComment, K_TopPI, K_DocOpen, K_Name, K_Eq, K_AttrDq, K_AttrSq, K_Enter, K_Empty,
            K_Text, K_Entity, K_Comment, K_Cdata, K_PI, K_Child, K_Closing, K_EndName, K_End, K_DocText,
            K_DocDq, K_DocSq, K_Subset, K_DocEnd, K_SubText, K_SubGt, K_SubDq, K_SubSq, K_SubComment,
            K_SubPI, K_SubEntity, K_SubElement, K_SubAttlist, K_SubNotation, K_SubEnd, 200,
        ];
        for k in all {
            let top = |doctype: Option<Next>| match k {
                K_TopComment => Some(Next::Comment),
                K_TopPI => Some(Next::Pi),
                K_Open => Some(Next::Start),
                K_DocOpen => doctype,
                _ => None,
            };
            assert_eq!(next(Place::Prolog, k), top(Some(Next::Doctype)), "kind {k}");
            assert_eq!(next(Place::Doctyped, k), top(None), "kind {k}");
            let epilog = match k {
                K_TopComment => Some(Next::Comment),
                K_TopPI => Some(Next::Pi),
                _ => None,
            };
            assert_eq!(next(Place::Epilog, k), epilog, "kind {k}");
            let inside = match k {
                K_Child => Some(Next::Start),
                K_Closing => Some(Next::End),
                K_Text | K_Entity => Some(Next::Run),
                K_Comment => Some(Next::Comment),
                K_Cdata => Some(Next::Cdata),
                K_PI => Some(Next::Pi),
                _ => None,
            };
            assert_eq!(next(Place::Inside, k), inside, "kind {k}");
            let tag = match k {
                K_Name => Some(InTag::Attr),
                K_Enter => Some(InTag::Enter),
                K_Empty => Some(InTag::Empty),
                _ => None,
            };
            assert_eq!(in_tag(k), tag, "kind {k}");
            assert_eq!(is_value(k), matches!(k, K_AttrDq | K_AttrSq), "kind {k}");
            assert_eq!(run_goes_on(k), matches!(k, K_Text | K_Entity), "kind {k}");
            assert_eq!(is_entity(k), k == K_Entity, "kind {k}");
        }
        assert_eq!(tag_words(), "'>' or an attribute");
        assert_eq!(value_words(), "a quoted value");
    }
}
