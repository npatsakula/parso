//! The AST-side context-sensitive checks: the two rules a CFG cannot
//! express — end-tag name equality and attribute uniqueness — walked
//! over the parsed AST by [`Xml::validate`](crate::Xml::validate).

use parso_core::cfg::Ast;

use crate::xml_grammar::{Node, Prod};
use crate::{Error, XmlTok};

/// Checks the two rules a CFG cannot express, over the parsed AST:
/// end-tag name equality and attribute uniqueness. The AST carries no
/// byte offsets, so these render as contract texts; the walk reports
/// the same findings with offsets.
pub(crate) fn check_names(
    ast: &Ast<XmlTok<'_>, Node, Prod>,
) -> Result<(), Error> {
    match ast {
        Ast::NonTerminal { node: Node::element, prod: Prod::pair, children } => {
            let name = children.first();
            let end = children.last();
            match (name, end) {
                (
                    Some(Ast::Terminal(XmlTok::Word(a))),
                    Some(Ast::Terminal(XmlTok::Word(b))),
                ) => {
                    if a != b {
                        return Err(Error::custom(format!(
                            "mismatched end tag: expected `</{a}>`, found `</{b}>`"
                        )));
                    }
                }
                _ => return Err(Error::custom("malformed element")),
            }
            for child in &children[1..children.len() - 1] {
                check_names(child)?;
            }
        }
        Ast::NonTerminal { node: Node::attrs, prod: Prod::cons, children } => {
            let mut names = Vec::new();
            collect_attr_names(ast, &mut names);
            let mut sorted = names.clone();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.len() != names.len() {
                return Err(Error::custom("duplicate attribute"));
            }
            for child in children {
                check_names(child)?;
            }
        }
        Ast::NonTerminal { children, .. } => {
            for child in children {
                check_names(child)?;
            }
        }
        Ast::Terminal(_) => {}
    }
    Ok(())
}

/// Walks an `attrs` nil/cons chain collecting attribute-name texts.
fn collect_attr_names<'x, 'i>(
    ast: &'x Ast<XmlTok<'i>, Node, Prod>,
    out: &mut Vec<&'x str>,
) {
    let Ast::NonTerminal { node: Node::attrs, prod: Prod::cons, children } = ast else {
        return;
    };
    if let Some(Ast::NonTerminal { node: Node::attr, children: attr_children, .. }) = children.first() {
        if let Some(Ast::Terminal(XmlTok::Word(n))) = attr_children.first() {
            out.push(n);
        }
    }
    if let Some(rest) = children.get(1) {
        collect_attr_names(rest, out);
    }
}
