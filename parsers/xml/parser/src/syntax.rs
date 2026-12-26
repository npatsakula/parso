//! What a token means where the document stands, asked of the grammar.
//!
//! Every event walk reads a token and has to know what it begins. Neither
//! decides: every answer here is a `choose_*` that `grammar!` emitted from
//! the parse plan of [`xml_grammar`](crate::grammar::xml_grammar), so a
//! token the grammar doesn't allow somewhere is refused there, and a
//! production added to the grammar is a compile error here until it has an
//! arm.
//!
//! Between events the walk stands at a [`Place`], which no type holds.
//!
//! What stays with the walks is what no grammar says: names that match,
//! attributes that don't repeat, references in range, the nesting limit
//! ([`crate::checks`]).

use crate::grammar::xml_grammar::{self as g, Prod};
use crate::grammar::xmllex;
use parso_core::source::TK_END;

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

/// Why a DOCTYPE didn't read: the words for what the grammar wanted and
/// the token that stood there, or none where the input ended.
pub(crate) type NotDoctype<T> = (&'static str, Option<T>);

/// Reads a DOCTYPE the walk passes over, from its `<!DOCTYPE`, `open`, to
/// its `>`: `'D' docitems '!'` with an internal subset as the grammar has
/// it, each token fetched by the walk and checked via `choose_*`.
/// Nothing is kept. The modes have matched the brackets up before a
/// token gets here; this is the grammar agreeing.
pub(crate) fn doctype<T: Copy, E>(
    open: T,
    kind: impl Fn(T) -> u8,
    mut fetch: impl FnMut() -> Result<Option<T>, E>,
) -> Result<Result<(), NotDoctype<T>>, E> {
    if kind(open) != xmllex::K_DocOpen {
        return Ok(Err(("<!DOCTYPE", Some(open))));
    }
    loop {
        let t = fetch()?;
        let k = t.map_or(TK_END, &kind);
        match g::choose_docitems(k) {
            Some(Prod::nil) => {
                if k == xmllex::K_DocEnd {
                    return Ok(Ok(()));
                }
                return Ok(Err(("!", t)));
            }
            Some(Prod::cons) => match g::choose_docitem(k) {
                Some(Prod::text | Prod::dq | Prod::sq) => {}
                Some(Prod::subset) => loop {
                    let t = fetch()?;
                    let k = t.map_or(TK_END, &kind);
                    match g::choose_subitems(k) {
                        Some(Prod::nil) => {
                            if k == xmllex::K_SubEnd {
                                break;
                            }
                            return Ok(Err(("]", t)));
                        }
                        Some(Prod::cons) => {
                            if g::choose_subitem(k).is_none() {
                                return Ok(Err(("subitem", t)));
                            }
                        }
                        None => return Ok(Err(("subitems", t))),
                        _ => unreachable!("all subitems productions covered"),
                    }
                },
                None => return Ok(Err(("docitem", t))),
                _ => unreachable!("all docitem productions covered"),
            },
            None => return Ok(Err(("docitems", t))),
            _ => unreachable!("all docitems productions covered"),
        }
    }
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

/// The message for a token [`next`] refused. A DOCTYPE and a second
/// element are named for what they are; anything else is shown.
pub(crate) fn refused(place: Place, kind: u8, text: &str) -> crate::ErrorKind {
    use crate::{ErrorKind, Expected, Found};
    let names = |names: &[&'static str]| Expected::Names(names.iter().map(|&n| n.into()).collect());
    let shown = || Found::Text(text.escape_debug().to_string());
    let (expected, found) = match place {
        Place::Inside => (names(&["text", "'<'"]), shown()),
        Place::Doctyped if kind == xmllex::K_DocOpen => (names(&["an element"]), Found::Named("a second DOCTYPE".into())),
        Place::Prolog | Place::Doctyped => (names(&["an element"]), shown()),
        Place::Epilog if kind == xmllex::K_DocOpen => {
            (names(&["the end of the document"]), Found::Named("a DOCTYPE after the document element".into()))
        }
        Place::Epilog if kind == xmllex::K_Open => {
            (names(&["the end of the document"]), Found::Named("content after the document element".into()))
        }
        Place::Epilog => (names(&["the end of the document"]), shown()),
    };
    ErrorKind::Syntax { expected, found, contexts: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::xmllex::*;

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
            // Inside a tag, on the grammar's `choose_*` tables: after the name
            // an attribute's name, `>` or `/>`; in an attribute `=` and a quoted
            // value; in a DOCTYPE `docitems`/`docitem`/`subitems`/`subitem`.
            match (k, g::choose_attrs(k)) {
                (K_Name, Some(Prod::cons)) => {}
                (K_Enter | K_Empty, Some(Prod::nil)) => match (k, g::choose_close(k)) {
                    (K_Enter, Some(Prod::pair)) | (K_Empty, Some(Prod::empty)) => {}
                    _ => panic!("kind {k} closes a tag as something else"),
                },
                (_, None) if !matches!(k, K_Name | K_Enter | K_Empty) => {}
                _ => panic!("kind {k} after a tag's name"),
            }
            match (k, g::choose_value(k)) {
                (K_AttrDq, Some(Prod::dq)) | (K_AttrSq, Some(Prod::sq)) => {}
                (_, None) if !matches!(k, K_AttrDq | K_AttrSq) => {}
                _ => panic!("kind {k} as an attribute's value"),
            }
            match (k, g::choose_docitems(k)) {
                (K_DocEnd, Some(Prod::nil)) => {}
                (K_DocText | K_DocDq | K_DocSq | K_Subset, Some(Prod::cons)) => {}
                (_, None) if !matches!(k, K_DocEnd | K_DocText | K_DocDq | K_DocSq | K_Subset) => {}
                _ => panic!("kind {k} in docitems"),
            }
            match (k, g::choose_docitem(k)) {
                (K_DocText, Some(Prod::text))
                | (K_DocDq, Some(Prod::dq))
                | (K_DocSq, Some(Prod::sq))
                | (K_Subset, Some(Prod::subset)) => {}
                (_, None) if !matches!(k, K_DocText | K_DocDq | K_DocSq | K_Subset) => {}
                _ => panic!("kind {k} in docitem"),
            }
            match (k, g::choose_subitems(k)) {
                (K_SubEnd, Some(Prod::nil)) => {}
                (
                    K_SubText | K_SubGt | K_SubDq | K_SubSq | K_SubComment | K_SubPI | K_SubEntity
                    | K_SubElement | K_SubAttlist | K_SubNotation,
                    Some(Prod::cons),
                ) => {}
                (_, None)
                    if !matches!(
                        k,
                        K_SubEnd
                            | K_SubText
                            | K_SubGt
                            | K_SubDq
                            | K_SubSq
                            | K_SubComment
                            | K_SubPI
                            | K_SubEntity
                            | K_SubElement
                            | K_SubAttlist
                            | K_SubNotation
                    ) => {}
                _ => panic!("kind {k} in subitems"),
            }
            match (k, g::choose_subitem(k)) {
                (K_SubText, Some(Prod::text))
                | (K_SubGt, Some(Prod::gt))
                | (K_SubDq, Some(Prod::dq))
                | (K_SubSq, Some(Prod::sq))
                | (K_SubComment, Some(Prod::comment))
                | (K_SubPI, Some(Prod::pi))
                | (K_SubEntity, Some(Prod::entity))
                | (K_SubElement, Some(Prod::element))
                | (K_SubAttlist, Some(Prod::attlist))
                | (K_SubNotation, Some(Prod::notation)) => {}
                (_, None)
                    if !matches!(
                        k,
                        K_SubText
                            | K_SubGt
                            | K_SubDq
                            | K_SubSq
                            | K_SubComment
                            | K_SubPI
                            | K_SubEntity
                            | K_SubElement
                            | K_SubAttlist
                            | K_SubNotation
                    ) => {}
                _ => panic!("kind {k} in subitem"),
            }
            assert_eq!(run_goes_on(k), matches!(k, K_Text | K_Entity), "kind {k}");
            assert_eq!(is_entity(k), k == K_Entity, "kind {k}");
        }
        // The end of input is a token no `choose_*` reads for these rules.
        assert_eq!(g::choose_attrs(TK_END), None);
        assert_eq!(g::choose_value(TK_END), None);
        assert_eq!(g::choose_docitems(TK_END), None);
        assert_eq!(g::choose_subitems(TK_END), None);
    }
}
