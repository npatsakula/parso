//! The catalogue of Nix's error messages, keyed by example sentences as
//! Menhir's `.messages` are: each sentence is refused at its end, and its
//! message is the help of every error found in the state it is refused
//! in. Built once, and checked as it is built: an entry that no longer
//! reaches an error at its end, or reaches the state of one before it,
//! is left out and said by [`check`], which a test holds to nothing.

use parso_core::recover::Catalogue;
use std::sync::OnceLock;

/// The sentences and their messages.
pub const ENTRIES: &[(&str, &str)] = &[
    ("let a = 1; a", "a `let` ends with `in` and the body its bindings are for: `let a = 1; in a`"),
    ("let a = 1; in", "`in` is followed by the body of the `let`: `let a = 1; in a`"),
    ("{ a = 1 }", "a binding ends with `;`: `{ a = 1; }`"),
    ("{ a }", "a binding is a name, `=` and a value, and `;`: `{ a = 1; }`, or `inherit a;`"),
    ("if a then b", "an `if` has an `else`: Nix has no `if` without one: `if a then b else c`"),
    ("[ 1,", "the items of a list are written apart with no comma: `[ 1 2 ]`"),
    ("f (a,", "a function takes one argument at a time, written after it: `f a b`"),
];

/// The catalogue, each entry where its sentence is refused.
pub fn catalogue() -> &'static Catalogue<'static> {
    static BUILT: OnceLock<Catalogue<'static>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let (entries, _) = checked();
        let tables = crate::grammar::nix::grammar::__parso_tables();
        tables.catalogue(&entries).0
    })
}

/// Each entry that does not reach an error at its end, or reaches the
/// state of one before it, said: none where the catalogue is sound.
pub fn check() -> Vec<String> {
    let (entries, mut wrong) = checked();
    let tables = crate::grammar::nix::grammar::__parso_tables();
    wrong.extend(tables.catalogue(&entries).1);
    wrong
}

fn checked() -> (Vec<(Vec<u8>, &'static str)>, Vec<String>) {
    let mut entries = Vec::new();
    let mut wrong = Vec::new();
    for (sentence, message) in ENTRIES {
        match crate::syntax::RECOVER.kinds(sentence) {
            Some(kinds) => entries.push((kinds, *message)),
            None => wrong.push(format!("{sentence:?} is refused by the lexer")),
        }
    }
    (entries, wrong)
}
