//! The DOM: an owned-or-borrowed element/text tree over the event
//! walk — comments and PIs are events, not nodes; mixed content is
//! the natural shape (both node kinds in one children list).

use std::borrow::Cow;

use parso_core::span::Span;

use crate::events::{Attr, Event};
use crate::grammar::xml_grammar::semantics::{self, Semantics};
use crate::{Error, Xml, checks};

struct DomBuilder<'i> {
    input: &'i str,
    max_depth: u32,
    stack: Vec<Element<'i>>,
    root: Option<Element<'i>>,
    opened_name: &'i str,
    attrs: Vec<Attr<'i>>,
    run_pieces: Vec<(&'i str, bool)>,
}

impl<'i> DomBuilder<'i> {
    fn new(input: &'i str, max_depth: u32) -> Self {
        DomBuilder {
            input,
            max_depth,
            stack: Vec::new(),
            root: None,
            opened_name: "",
            attrs: Vec::new(),
            run_pieces: Vec::new(),
        }
    }

    #[inline(always)]
    fn text_of(&mut self, first: &'i str, entity: bool) -> Result<Cow<'i, str>, Error> {
        if !entity && self.run_pieces.is_empty() {
            return Ok(Cow::Borrowed(first));
        }
        self.text_of_slow(first, entity)
    }

    #[cold]
    #[inline(never)]
    fn text_of_slow(&mut self, first: &'i str, entity: bool) -> Result<Cow<'i, str>, Error> {
        let extra: usize = self.run_pieces.iter().map(|p| p.0.len()).sum();
        let mut out = String::with_capacity(first.len() + extra);
        let mut res = push_piece(self.input, &mut out, first, entity);
        if res.is_ok() {
            for &(text, ent) in &self.run_pieces {
                if let Err(e) = push_piece(self.input, &mut out, text, ent) {
                    res = Err(e);
                    break;
                }
            }
        }
        self.run_pieces.clear();
        res.map(|()| Cow::Owned(out))
    }

    #[cold]
    #[inline(never)]
    fn dom_err(&self, msg: &'static str) -> Error {
        Error::custom(msg)
    }
}

fn push_piece(input: &str, out: &mut String, text: &str, entity: bool) -> Result<(), Error> {
    if entity {
        let at = text.as_ptr() as usize - input.as_ptr() as usize;
        out.push(crate::events::expand_entity(text, at)?);
    } else {
        out.push_str(text);
    }
    Ok(())
}

impl<'i> Semantics<'i> for DomBuilder<'i> {
    type Error = Error;
    type Document = ();
    type Mitem = ();
    type Opened = ();
    type Start = ();
    type Empty = ();
    type End = ();
    type Attr = ();
    type Dup = &'i str;
    type Value = Cow<'i, str>;
    type PieceText = ();
    type PieceEntity = ();
    type RunText = ();
    type RunEntity = ();
    type Markup = ();

    #[inline]
    fn document_document(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    #[inline]
    fn mitem_comment(&mut self, _span: Span, _text: &'i str) -> Result<(), Error> {
        Ok(())
    }

    #[inline]
    fn mitem_pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        if checks::pi_parts(&text[2..text.len() - 2]).is_none() {
            return Err(Error::at(span.range().start, checks::no_pi_target()));
        }
        Ok(())
    }

    #[inline]
    fn opened(&mut self, _span: Span, name: &'i str) -> Result<(), Error> {
        if self.attrs.len() > checks::FIRST
            && checks::repeated_late(self.attrs.iter().map(|a| a.name)).is_some()
        {
            return Err(self.dom_err("duplicate attribute"));
        }
        self.opened_name = name;
        Ok(())
    }

    #[inline]
    fn start(&mut self, _span: Span) -> Result<(), Error> {
        if self.stack.len() as u32 >= self.max_depth {
            return Err(self.dom_err("nesting limit"));
        }
        let attrs = std::mem::take(&mut self.attrs);
        self.stack.push(Element {
            name: self.opened_name,
            attrs,
            children: Vec::new(),
        });
        Ok(())
    }

    #[inline]
    fn empty(&mut self, _span: Span) -> Result<(), Error> {
        let attrs = std::mem::take(&mut self.attrs);
        let el = Element {
            name: self.opened_name,
            attrs,
            children: Vec::new(),
        };
        attach(&mut self.stack, &mut self.root, Node::Element(el));
        Ok(())
    }

    #[inline]
    fn end(&mut self, _span: Span, _start: (), end_name: &'i str) -> Result<(), Error> {
        let el = self.stack.pop().expect("the walker matches every end tag");
        if el.name != end_name {
            return Err(self.dom_err("mismatched end tag"));
        }
        attach(&mut self.stack, &mut self.root, Node::Element(el));
        Ok(())
    }

    #[inline]
    fn dup(&mut self, span: Span, name: &'i str) -> Result<&'i str, Error> {
        if checks::among_first(&self.attrs, name) {
            return Err(Error::at(span.range().start, checks::duplicate(name)));
        }
        Ok(name)
    }

    #[inline]
    fn attr_attr(&mut self, _span: Span, name: &'i str, value: Cow<'i, str>) -> Result<(), Error> {
        self.attrs.push(Attr { name, value });
        Ok(())
    }

    #[inline]
    fn value_dq(&mut self, span: Span, text: &'i str) -> Result<Cow<'i, str>, Error> {
        crate::events::attr_value(text, span.range().start)
    }

    #[inline]
    fn value_sq(&mut self, span: Span, text: &'i str) -> Result<Cow<'i, str>, Error> {
        crate::events::attr_value(text, span.range().start)
    }

    #[inline]
    fn piece_text(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.run_pieces.push((text, false));
        Ok(())
    }

    #[inline]
    fn piece_entity(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.run_pieces.push((text, true));
        Ok(())
    }

    #[inline]
    fn run_text(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        let cow = self.text_of(text, false)?;
        attach(&mut self.stack, &mut self.root, Node::Text(cow));
        Ok(())
    }

    #[inline]
    fn run_entity(&mut self, _span: Span, entity: &'i str) -> Result<(), Error> {
        let cow = self.text_of(entity, true)?;
        attach(&mut self.stack, &mut self.root, Node::Text(cow));
        Ok(())
    }

    #[inline]
    fn markup_elem(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    #[inline]
    fn markup_comment(&mut self, _span: Span, _text: &'i str) -> Result<(), Error> {
        Ok(())
    }

    #[inline]
    fn markup_cdata(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        attach(&mut self.stack, &mut self.root, Node::Text(Cow::Borrowed(&text[9..text.len() - 3])));
        Ok(())
    }

    #[inline]
    fn markup_pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        if checks::pi_parts(&text[2..text.len() - 2]).is_none() {
            return Err(Error::at(span.range().start, checks::no_pi_target()));
        }
        Ok(())
    }
}

    /// Parses a whole document to the DOM (an owned-or-borrowed
    /// Element/Text tree with mixed content; comments and PIs are not
    /// DOM nodes — they are events only).
impl Xml {
    pub fn dom<'a>(&self, input: &'a str) -> Result<Document<'a>, Error> {
        let bom = crate::events::bom_len(input.as_bytes()).unwrap_or(0);
        let body = &input[bom..];
        if let Ok((scan, 0)) = crate::grammar::xmllex::structural_open(body) {
            let mut builder = DomBuilder::new(body, self.max_depth);
            if semantics::parse_tokens(body, &scan.spans, &scan.kinds, &mut builder).is_ok()
                && let Some(root) = builder.root
            {
                return Ok(Document { root });
            }
        }
        Err(self.dom_error(input))
    }

    #[cold]
    #[inline(never)]
    fn dom_error(&self, input: &str) -> Error {
        let mut events = self.events(input);
        let mut stack: Vec<Element> = Vec::new();
        let mut root: Option<Element> = None;
        loop {
            match events.next_event() {
                Ok(Some(ev)) => match ev {
                    Event::StartTag { name, attrs, self_closing } => {
                        if self_closing {
                            let el = Element { name, attrs, children: Vec::new() };
                            attach(&mut stack, &mut root, Node::Element(el));
                        } else {
                            stack.push(Element { name, attrs, children: Vec::new() });
                        }
                    }
                    Event::EndTag { .. } => {
                        let el = stack.pop().expect("the walker matches every end tag");
                        attach(&mut stack, &mut root, Node::Element(el));
                    }
                    Event::Text(t) => attach(&mut stack, &mut root, Node::Text(t)),
                    Event::Cdata(t) => attach(&mut stack, &mut root, Node::Text(Cow::Borrowed(t))),
                    Event::Comment { .. } | Event::PI { .. } => {}
                },
                Ok(None) => return Error::custom("no document element"),
                Err(e) => return e,
            }
        }
    }
}

/// Parses a whole document to the DOM, with the default nesting limit.
pub fn dom(input: &str) -> Result<Document<'_>, Error> {
    Xml::new().dom(input)
}

/// A DOM node: an element or a text run. Mixed content is the natural
/// shape — both kinds sit in the same children list.
#[derive(Debug, Clone, PartialEq)]
pub enum Node<'a> {
    Element(Element<'a>),
    Text(Cow<'a, str>),
}

/// An element: borrowed name, attributes and children (comments and
/// PIs are events, not nodes).
#[derive(Debug, Clone, PartialEq)]
pub struct Element<'a> {
    pub name: &'a str,
    pub attrs: Vec<Attr<'a>>,
    pub children: Vec<Node<'a>>,
}

/// A parsed document: exactly one root element (the walker enforces
/// that before the DOM is built).
#[derive(Debug, Clone, PartialEq)]
pub struct Document<'a> {
    pub root: Element<'a>,
}

fn attach<'a>(
    stack: &mut Vec<Element<'a>>,
    root: &mut Option<Element<'a>>,
    node: Node<'a>,
) {
    if let Some(top) = stack.last_mut() {
        top.children.push(node);
    } else if let Node::Element(el) = node {
        // Only the document element can arrive with an empty stack:
        // the walker rejects text and CDATA outside element content.
        *root = Some(el);
    }
}
