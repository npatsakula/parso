//! What a token means where the document stands, asked of the grammar.
//!
//! Both event walks, the one over a batch and the one over windows, read
//! a token and have to know what it begins. Neither decides: every answer
//! here is a `choose_*` that `grammar!` emitted from the parse plan of
//! [`xml_grammar`](crate::grammar::xml_grammar), so a token the grammar doesn't
//! allow somewhere is refused there by both walks, and a production added
//! to the grammar is a compile error here until it has an arm.
//!
//! Inside one event the order is the grammar's too: a tag's name, its
//! attributes and how it closes, and an end tag's name and `>`, are read
//! on the positions of `xml_grammar::steps`, so a walk that forgot the
//! `=` of an attribute wouldn't compile. An end tag is read from the
//! position its start tag left ([`Open`]), which the walks keep with the
//! element's name. Between events the walk stands at a [`Place`], which
//! no type holds: a position can't outlive the call that returns an
//! event.
//!
//! What stays with the walks is what no grammar says: names that match,
//! attributes that don't repeat, references in range, the nesting limit
//! ([`crate::checks`]).

use crate::grammar::xml_grammar::{self as g, Prod};
use crate::grammar::xmllex;
use parso_core::source::{Kinds, Tok, Toks, TK_END};

pub(crate) use crate::grammar::xml_grammar::steps as st;

/// Inside an open element, after its `>`: what a start tag that isn't
/// empty leaves and what the element's end tag has to be given to be
/// read at all. The walks keep one for each open element beside its
/// name, and it is no bytes. The place is in the grammar's `@end`, the
/// semantics' rule for an end tag (`close$act3` is how the lowering
/// names it; the `>` is `@start`'s own rule, `close$act2`): the walk
/// enters both to read the `>`, and is here once it has.
pub(crate) type Open = st::At_close_act3__action_1<st::Root>;

/// After an open element's content, before its `</`: where [`Open`]
/// leads once the content is read.
pub(crate) type Closing = st::At_close_act3__action_2<st::Root>;

/// One token a walk fetched, as the cursor a step pulls it from. The
/// walks fetch for themselves, since a fetch can fail or want more input,
/// and hand each token over through this, so a token is still held once
/// and accepted once.
struct Fetched(u8);

impl Kinds for Fetched {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        self.0
    }
    #[inline(always)]
    fn advance(&mut self) {}
}

impl Toks for Fetched {
    #[inline(always)]
    fn take(&mut self) -> Tok {
        Tok { kind: self.0, start: 0, len: 0 }
    }
}

/// A fetched token of `kind`, or the end of input, held for the step
/// that reads it.
#[inline(always)]
pub(crate) fn held(kind: Option<u8>) -> st::Held {
    st::pull(&mut Fetched(kind.unwrap_or(TK_END)))
}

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
/// it, each token fetched by the walk and read by the position it stands
/// at. Nothing is kept. The modes have matched the brackets up before a
/// token gets here; this is the grammar agreeing, and what the walks had
/// in its place was a loop looking for the `>`.
pub(crate) fn doctype<T: Copy, E>(
    open: T,
    kind: impl Fn(T) -> u8,
    mut fetch: impl FnMut() -> Result<Option<T>, E>,
) -> Result<Result<st::Root, NotDoctype<T>>, E> {
    macro_rules! read {
        ($at:expr, $t:expr) => {{
            let t: Option<T> = $t;
            match $at.accept(held(t.map(&kind))) {
                Ok(next) => next,
                Err((refused, _)) => return Ok(Err((refused.words, t))),
            }
        }};
    }
    macro_rules! chosen {
        ($at:expr, $t:expr) => {
            match $at.choose($t.map_or(TK_END, &kind)) {
                Ok(choice) => choice,
                Err(refused) => return Ok(Err((refused.words, $t))),
            }
        };
    }
    let mut items = read!(st::begin_doctype().only(), Some(open)).enter();
    loop {
        let t = fetch()?;
        let item = match chosen!(items, t) {
            st::Choice_docitems::nil(end) => return Ok(Ok(read!(end, t))),
            st::Choice_docitems::cons(item) => item,
        };
        items = match chosen!(item.enter(), t) {
            st::Choice_docitem::text(text) => read!(text, t).1,
            st::Choice_docitem::dq(quoted) => read!(quoted, t).1,
            st::Choice_docitem::sq(quoted) => read!(quoted, t).1,
            st::Choice_docitem::subset(bracket) => {
                let mut inside = read!(bracket, t).enter();
                loop {
                    let t = fetch()?;
                    let item = match chosen!(inside, t) {
                        st::Choice_subitems::nil(close) => break read!(close, t),
                        st::Choice_subitems::cons(item) => item,
                    };
                    inside = match chosen!(item.enter(), t) {
                        st::Choice_subitem::text(at) => read!(at, t).1,
                        st::Choice_subitem::gt(at) => read!(at, t),
                        st::Choice_subitem::dq(at) => read!(at, t).1,
                        st::Choice_subitem::sq(at) => read!(at, t).1,
                        st::Choice_subitem::comment(at) => read!(at, t).1,
                        st::Choice_subitem::pi(at) => read!(at, t).1,
                        st::Choice_subitem::entity(at) => read!(at, t),
                        st::Choice_subitem::element(at) => read!(at, t),
                        st::Choice_subitem::attlist(at) => read!(at, t),
                        st::Choice_subitem::notation(at) => read!(at, t),
                    }
                    .enter();
                }
            }
        }
        .enter();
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
            // Inside a tag, on the steps: after the name an attribute's
            // name, `>` or `/>`; in an attribute `=` and a quoted value;
            // in an end tag a name and `>`. Each refusal is the grammar's
            // words for the place. The markers (`@opened`, `@dup`,
            // `@start`, `@empty`, `@end`) are the semantics' rules, each
            // over what stands before it: the walk enters one to read
            // that itself, and passes over the `@start` and the `@end`
            // with `delegated()`.
            let tag_name = || st::begin_tag().only().enter().only();
            let after_name = || tag_name().accept(held(Some(K_Name))).expect("a name").1.enter();
            match (k, after_name().choose(k)) {
                (K_Name, Ok(st::Choice_attrs::cons(_))) => {}
                (K_Enter | K_Empty, Ok(st::Choice_attrs::nil(close))) => match (k, close.enter().choose(k)) {
                    (K_Enter, Ok(st::Choice_close::pair(gt))) => {
                        let _inside: Open = gt.enter().only().enter().only().accept(held(Some(k))).expect("`>`");
                    }
                    (K_Empty, Ok(st::Choice_close::empty(slash))) => {
                        let _whole: st::Root = slash.enter().only().accept(held(Some(k))).expect("`/>`");
                    }
                    _ => panic!("kind {k} closes a tag as something else"),
                },
                (_, Err(refused)) if !matches!(k, K_Name | K_Enter | K_Empty) => {
                    assert_eq!(refused.words, "'>' or an attribute", "kind {k}")
                }
                _ => panic!("kind {k} after a tag's name"),
            }
            let name = tag_name().accept(held(Some(k)));
            assert_eq!(name.as_ref().err().map(|(refused, _)| refused.words), (k != K_Name).then_some("a name"), "kind {k}");
            let attr = || st::begin_attr().only().enter().only().accept(held(Some(K_Name))).expect("a name").1;
            let eq = attr().accept(held(Some(k)));
            assert_eq!(
                eq.as_ref().err().map(|(refused, _)| refused.words),
                (k != K_Eq).then_some("'=' after an attribute name"),
                "kind {k}"
            );
            let value = attr().accept(held(Some(K_Eq))).expect("`=`").enter().choose(k);
            match (k, value) {
                (K_AttrDq, Ok(st::Choice_value::dq(_))) | (K_AttrSq, Ok(st::Choice_value::sq(_))) => {}
                (_, Err(refused)) if !matches!(k, K_AttrDq | K_AttrSq) => {
                    assert_eq!(refused.words, "a quoted value", "kind {k}")
                }
                _ => panic!("kind {k} as an attribute's value"),
            }
            let closing = Closing::resumed().accept(held(Some(k)));
            assert_eq!(closing.as_ref().err().map(|(refused, _)| refused.words), (k != K_Closing).then_some("</"), "kind {k}");
            let end_name = || Closing::resumed().accept(held(Some(K_Closing))).expect("`</`");
            let named = end_name().accept(held(Some(k)));
            assert_eq!(named.as_ref().err().map(|(refused, _)| refused.words), (k != K_EndName).then_some("a name"), "kind {k}");
            let end = end_name().accept(held(Some(K_EndName))).expect("a name").1.accept(held(Some(k)));
            assert_eq!(end.as_ref().err().map(|(refused, _)| refused.words), (k != K_End).then_some(">"), "kind {k}");
            // The end tag's `>` is the last of `@end`'s rule: the whole end tag is read.
            let _whole: st::Root = end_name().accept(held(Some(K_EndName))).expect("a name").1.accept(held(Some(K_End))).expect("`>`");
            assert_eq!(run_goes_on(k), matches!(k, K_Text | K_Entity), "kind {k}");
            assert_eq!(is_entity(k), k == K_Entity, "kind {k}");
        }
        // The end of input is a token no position reads.
        let (refused, _) = st::begin_tag().only().enter().only().accept(held(None)).err().expect("the end is no name");
        assert_eq!(refused.words, "a name");
    }
}
