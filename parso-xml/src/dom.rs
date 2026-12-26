//! The DOM: an owned-or-borrowed element/text tree over the event
//! walk — comments and PIs are events, not nodes; mixed content is
//! the natural shape (both node kinds in one children list).

use std::borrow::Cow;

use crate::events::{Attr, Event, Events};
use crate::{Error, Xml};

    /// Parses a whole document to the DOM (an owned-or-borrowed
    /// Element/Text tree with mixed content; comments and PIs are not
    /// DOM nodes — they are events only).
impl Xml {
    pub fn dom<'a>(&self, input: &'a str) -> Result<Document<'a>, Error> {
        let mut events = self.events(input);
        let mut stack: Vec<Element> = Vec::new();
        let mut root: Option<Element> = None;
        while let Some(ev) = events.next_event()? {
            match ev {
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
                // CDATA is character data: a text node, raw body.
                Event::Cdata(t) => attach(&mut stack, &mut root, Node::Text(Cow::Borrowed(t))),
                Event::Comment { .. } | Event::PI { .. } => {}
            }
        }
        let root = root.ok_or_else(|| Error::custom("no document element"))?;
        Ok(Document { root })
    }
}

/// Parses a whole document to the DOM, constructing the handle per
/// call.
pub fn dom(input: &str) -> Result<Document<'_>, Error> {
    Xml::new()?.dom(input)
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
