//! The bridge between a lexer's token kinds and a grammar's terminals:
//! the construction check that proves the mapping total. The mapping itself
//! cannot be inferred (a kind is a bare index into the lexer's rules;
//! a terminal's char is free vocabulary — `'t'` for the `true` rule),
//! so the DSL declares it once and [`Bridge::new`] PROVES it:
//!
//! * the grammar-side arrays are parallel and their kinds are a
//!   permutation of `0..rules.len()` — distinct, in range, covering
//!   every rule, so a lexer that grows a variant is a construction
//!   failure, not a silent misparse;
//! * the declared terminal set and the grammar's used terminal set
//!   agree in BOTH directions — no orphan kinds, no unproducible
//!   terminals;
//! * every `Exact` terminal's rule is a fixed literal
//!   ([`crate::re::Re::literal`]) — the print spelling is DERIVED
//!   from the rule itself, so the section law cannot drift through a
//!   hand-maintained spelling table.
//!
//! Construction is the proof: a [`Bridge`] exists only for a closed
//! mapping, and every consumer (the token mapper, the print
//! spellings) reads the proved data.

use std::collections::BTreeSet;
use std::fmt;

use crate::cfg::{Grammar, Sym};
use crate::re::Re;

/// A grammar terminal: [`crate::cfg::Sym`] minus `NonTerm` — the
/// closed vocabulary both sides of the bridge speak. The tables'
/// terminal class is the same enum, held under [`crate::lr`].
#[doc(inline)]
pub use crate::lr::Term;

/// Why the scanner↔parser bridge could not be proved closed (the
/// `LexCtorError`/`CfgError` house style: kind indices and both
/// sides named).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompatError<Ex, Pn> {
    /// The grammar-side arrays are not parallel (emitted together by
    /// one macro — a macro bug, not a user error).
    LengthMismatch { terminals: usize, kinds: usize },
    /// Two declarations claim the same kind.
    DuplicateKind {
        kind: u8,
        first: Term<Ex, Pn>,
        second: Term<Ex, Pn>,
    },
    /// A declared kind index is at or past the lexer's rule count —
    /// the lexer lost a variant.
    KindOutOfRange { kind: u8, rules: usize },
    /// The distinct declared kinds do not cover the lexer's rules —
    /// the lexer grew a variant no terminal names (the failure a
    /// `_ => …` catch-all arm would silently absorb).
    KindCountMismatch { kinds: usize, rules: usize },
    /// The grammar uses a terminal the bridge does not carry.
    CfgTerminalAbsent(Term<Ex, Pn>),
    /// The bridge carries a terminal no production uses.
    DeclaredTerminalUnused(Term<Ex, Pn>),
    /// An `Exact` terminal's rule is not a fixed literal — no print
    /// spelling can be derived (the section law would rest on a
    /// hand-maintained table).
    NoFixedSpelling {
        kind: usize,
        term: Term<Ex, Pn>,
    },
}

impl<Ex: fmt::Display, Pn: fmt::Display> fmt::Display for CompatError<Ex, Pn> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompatError::LengthMismatch { terminals, kinds } => write!(
                f,
                "the terminal table has {terminals} entries but \
                 {kinds} kind references (they are emitted as \
                 parallel arrays)"
            ),
            CompatError::DuplicateKind {
                kind,
                first,
                second,
            } => write!(
                f,
                "kind {kind} is claimed twice, by {first} and \
                 {second} — one token, one terminal"
            ),
            CompatError::KindOutOfRange { kind, rules } => write!(
                f,
                "kind {kind} is at or past the lexer's {rules} \
                 rules — the terminal table is staler than the \
                 lexer (a variant was removed)"
            ),
            CompatError::KindCountMismatch { kinds, rules } => {
                write!(
                    f,
                    "the lexer has {rules} rules but {kinds} carry \
                     terminals: a token of a kind with no terminal \
                     would parse as nothing; declare every token"
                )
            }
            CompatError::CfgTerminalAbsent(t) => write!(
                f,
                "the grammar uses terminal {t}, which no token \
                 kind produces — no input could ever satisfy it"
            ),
            CompatError::DeclaredTerminalUnused(t) => write!(
                f,
                "terminal {t} is declared but no production uses \
                 it — dead vocabulary; remove the declaration or \
                 the rule"
            ),
            CompatError::NoFixedSpelling { kind, term } => write!(
                f,
                "terminal {term} (kind {kind}) is exact but its \
                 rule is not a fixed literal — no print spelling \
                 can be derived from the rule; give it a literal \
                 rule or a payload terminal"
            ),
        }
    }
}

impl<Ex: fmt::Display + fmt::Debug, Pn: fmt::Display + fmt::Debug>
    std::error::Error for CompatError<Ex, Pn>
{
}

/// The PROVED bridge: a kind↔terminal bijection plus the print
/// spellings derived from the rules. Exists only for a closed
/// mapping — construction ([`Bridge::new`]) is the closure proof.
#[derive(Clone, Debug)]
pub struct Bridge<Pn> {
    /// Kind-indexed (one entry per lexer rule, in rule order).
    kind_term: Vec<Term<char, Pn>>,
    /// The fixed print spelling per kind, where the terminal is
    /// `Exact` (`None` for payloads — they print their captured
    /// text). Kept for the crate's own tests, which hold what the
    /// derivation says; the proof itself stays in [`Bridge::new`],
    /// which refuses an `Exact` terminal with no fixed literal.
    #[cfg(test)]
    spellings: Vec<Option<String>>,
}

impl<Pn> Bridge<Pn>
where
    Pn: Ord + Clone + fmt::Display,
{
    /// Proves the bridge closed. `terminals`/`kinds` are the
    /// grammar-side parallel arrays (the DSL's declarations);
    /// `regexes` is the runtime lexer's rule list (kind = index).
    pub fn new<Nt, Pr, Nd>(
        grammar: &Grammar<char, Pn, Nt, Pr, Nd>,
        regexes: &[Re<char>],
        terminals: &[Term<char, Pn>],
        kinds: &[u8],
    ) -> Result<Self, CompatError<char, Pn>> {
        let literals: Vec<Option<String>> =
            regexes.iter().map(|re| re.literal().map(|chars| chars.into_iter().collect())).collect();
        let literals: Vec<Option<&str>> = literals.iter().map(Option::as_deref).collect();
        Self::of_literals(grammar, &literals, terminals, kinds)
    }

    /// [`Bridge::new`] of what it reads of a rule list: by kind, the
    /// one text the rule's language is, where it is one. A `lexer!`
    /// expansion has it as `LITERALS`, so nothing of the lexer is
    /// built for the proof.
    pub fn of_literals<Nt, Pr, Nd>(
        grammar: &Grammar<char, Pn, Nt, Pr, Nd>,
        literals: &[Option<&str>],
        terminals: &[Term<char, Pn>],
        kinds: &[u8],
    ) -> Result<Self, CompatError<char, Pn>> {
        if terminals.len() != kinds.len() {
            return Err(CompatError::LengthMismatch {
                terminals: terminals.len(),
                kinds: kinds.len(),
            });
        }
        let rules = literals.len();
        // Parallel → kind-indexed: every kind in range, first claim
        // wins reporting on the second.
        let mut kind_term: Vec<Option<Term<char, Pn>>> =
            vec![None; rules];
        for (term, &kind) in terminals.iter().zip(kinds) {
            let slot = kind_term
                .get_mut(kind as usize)
                .ok_or(CompatError::KindOutOfRange {
                    kind,
                    rules,
                })?;
            if let Some(first) = slot.as_ref() {
                return Err(CompatError::DuplicateKind {
                    kind,
                    first: first.clone(),
                    second: term.clone(),
                });
            }
            *slot = Some(term.clone());
        }
        // Count + distinct + in range ⇒ permutation ⇒ every rule
        // kind carries a terminal (the totality half of the
        // bijection).
        let declared = kind_term.iter().filter(|s| s.is_some()).count();
        if declared != rules {
            return Err(CompatError::KindCountMismatch {
                kinds: declared,
                rules,
            });
        }
        let kind_term: Vec<Term<char, Pn>> = kind_term
            .into_iter()
            .map(|s| s.expect("the count check proved totality"))
            .collect();
        // The declared set vs the grammar's used terminal set, both
        // directions.
        let declared_set: BTreeSet<Term<char, Pn>> =
            kind_term.iter().cloned().collect();
        let used: BTreeSet<Term<char, Pn>> = grammar
            .nodes
            .values()
            .flat_map(|nts_of_node| nts_of_node.values())
            .flat_map(|prods| prods.values())
            .flat_map(|syms| syms.iter())
            .filter_map(|sym| match sym {
                Sym::Exact(e) => Some(Term::Exact(e.clone())),
                Sym::Payload(p) => Some(Term::Payload(p.clone())),
                Sym::NonTerm(_) => None,
            })
            .collect();
        for t in &used {
            if !declared_set.contains(t) {
                return Err(CompatError::CfgTerminalAbsent(t.clone()));
            }
        }
        for t in &declared_set {
            if !used.contains(t) {
                return Err(CompatError::DeclaredTerminalUnused(
                    t.clone(),
                ));
            }
        }
        // Print spellings derive from the rules themselves — an
        // `Exact` terminal without a fixed literal cannot have one.
        let spellings: Vec<Option<String>> = kind_term
            .iter()
            .enumerate()
            .map(|(kind, term)| match term {
                Term::Exact(_) => literals[kind].map(str::to_string),
                Term::Payload(_) => None,
            })
            .collect();
        for (kind, (term, sp)) in
            kind_term.iter().zip(spellings.iter()).enumerate()
        {
            if matches!(term, Term::Exact(_)) && sp.is_none() {
                return Err(CompatError::NoFixedSpelling {
                    kind,
                    term: term.clone(),
                });
            }
        }
        Ok(Bridge {
            kind_term,
            #[cfg(test)]
            spellings,
        })
    }

    /// The terminal a lexer kind maps to (`None` past the rule
    /// count — kinds the scanner cannot emit).
    pub fn term_of(&self, kind: usize) -> Option<&Term<char, Pn>> {
        self.kind_term.get(kind)
    }

    /// The fixed print spelling of an exact terminal — derived from
    /// its rule ([`Bridge::new`] proved it exists). `None` for
    /// payload terminals and unknown chars. Held by the crate's own
    /// tests; nothing in the crate reads it.
    #[cfg(test)]
    pub fn exact_spelling(&self, c: char) -> Option<&str> {
        for (kind, term) in self.kind_term.iter().enumerate() {
            if let Term::Exact(e) = term
                && *e == c
            {
                return self.spellings[kind].as_deref();
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfg::{Grammar, Sym};

    type G = Grammar<char, &'static str, &'static str, &'static str,
        &'static str>;

    /// `s ::= '{' Str '}'` — one exact terminal, one payload.
    fn grammar() -> G {
        Grammar::from_prods([(
            "n",
            "s",
            Some("wrap"),
            vec![
                Sym::Exact('{'),
                Sym::Payload("Str"),
                Sym::Exact('}'),
            ],
        )])
        .expect("a well-formed grammar")
    }

    fn regexes() -> Vec<Re<char>> {
        vec![
            Re::string("str".chars()),   // hmm — payload rules are
                                         // classes in practice; any
                                         // Re works for closure
            Re::sym('{'),
            Re::sym('}'),
        ]
    }

    /// The closed mapping: `{`→rule 1, `}`→rule 2, Str→rule 0.
    fn bridge() -> Bridge<&'static str> {
        Bridge::new(
            &grammar(),
            &regexes(),
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('}'),
            ],
            &[0, 1, 2],
        )
        .expect("closed")
    }

    #[test]
    fn a_closed_mapping_proves() {
        let b = bridge();
        assert_eq!(b.term_of(1), Some(&Term::Exact('{')));
        assert_eq!(b.term_of(0), Some(&Term::Payload("Str")));
        assert_eq!(b.term_of(3), None);
        // spellings derive from the rules, not a table
        assert_eq!(b.exact_spelling('{'), Some("{"));
        assert_eq!(b.exact_spelling('}'), Some("}"));
        assert_eq!(b.exact_spelling('x'), None);
    }

    /// A terminal's char is free vocabulary: its spelling is its rule's
    /// text and need not contain the char (xml's `\\` terminal, whose
    /// token is spelled `</`).
    #[test]
    fn a_free_vocabulary_terminal_spells_its_rule() {
        let g: G = Grammar::from_prods([("n", "s", Some("close"), vec![Sym::Exact('x')])])
            .expect("a well-formed grammar");
        let b = Bridge::new(&g, &[Re::string("close".chars())], &[Term::Exact('x')], &[0])
            .expect("closed");
        assert_eq!(b.exact_spelling('x'), Some("close"));
        assert_eq!(b.exact_spelling('c'), None);
    }

    #[test]
    fn the_lexer_growing_a_variant_fails_loudly() {
        // 4 rules, 3 terminals — what a catch-all arm would hide
        let mut rx = regexes();
        rx.push(Re::string("new".chars()));
        let err = Bridge::new(
            &grammar(),
            &rx,
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('}'),
            ],
            &[0, 1, 2],
        )
        .unwrap_err();
        assert_eq!(
            err,
            CompatError::KindCountMismatch { kinds: 3, rules: 4 }
        );
        let msg = err.to_string();
        assert!(
            msg.contains("4 rules but 3") && msg.contains("declare every token"),
            "{msg}"
        );
    }

    #[test]
    fn duplicate_claims_and_range_fail() {
        let rx = regexes();
        let err = Bridge::new(
            &grammar(),
            &rx,
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('}'),
            ],
            &[1, 1, 2],
        )
        .unwrap_err();
        assert!(
            matches!(err, CompatError::DuplicateKind { kind: 1, .. }),
            "{err:?}"
        );
        assert!(
            err.to_string().contains("claimed twice"),
            "{}",
            err
        );
        let err = Bridge::new(
            &grammar(),
            &rx,
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('}'),
            ],
            &[0, 7, 2],
        )
        .unwrap_err();
        assert!(
            matches!(err, CompatError::KindOutOfRange { kind: 7, .. }),
            "{err:?}"
        );
        // parallel-array skew (a macro bug, still named)
        let err = Bridge::new(
            &grammar(),
            &rx,
            &[Term::Payload("Str")],
            &[0, 1],
        )
        .unwrap_err();
        assert!(
            matches!(err, CompatError::LengthMismatch { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn both_vocabulary_directions_fail() {
        let rx = regexes();
        // the grammar uses '}' but the bridge maps it to 'x'
        let err = Bridge::new(
            &grammar(),
            &rx,
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('x'),
            ],
            &[0, 1, 2],
        )
        .unwrap_err();
        assert_eq!(
            err,
            CompatError::CfgTerminalAbsent(Term::Exact('}'))
        );
        assert!(
            err.to_string().contains("no token kind produces"),
            "{}",
            err
        );
        // the bridge carries Num, no production uses it
        let err = Bridge::new(
            &grammar(),
            &rx,
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('}'),
                Term::Payload("Num"),
            ],
            &[0, 1, 2, 0],
        )
        .unwrap_err();
        // kind 0 claimed twice by Str and Num — the duplicate fires
        // first; use a fourth rule to hit the unused direction
        assert!(matches!(err, CompatError::DuplicateKind { .. }));
        let mut rx4 = regexes();
        rx4.push(Re::set('0'..='9').plus());
        let err = Bridge::new(
            &grammar(),
            &rx4,
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('}'),
                Term::Payload("Num"),
            ],
            &[0, 1, 2, 3],
        )
        .unwrap_err();
        assert_eq!(
            err,
            CompatError::DeclaredTerminalUnused(Term::Payload("Num"))
        );
        assert!(
            err.to_string().contains("dead vocabulary"),
            "{}",
            err
        );
    }

    #[test]
    fn exact_terminals_need_fixed_literals() {
        // rule 2 is a character CLASS mapped to an exact terminal —
        // no print spelling can be derived
        let mut rx = regexes();
        rx[2] = Re::set(['}', ']']);
        let err = Bridge::new(
            &grammar(),
            &rx,
            &[
                Term::Payload("Str"),
                Term::Exact('{'),
                Term::Exact('}'),
            ],
            &[0, 1, 2],
        )
        .unwrap_err();
        assert_eq!(
            err,
            CompatError::NoFixedSpelling {
                kind: 2,
                term: Term::Exact('}'),
            }
        );
        assert!(
            err.to_string().contains("no print spelling"),
            "{}",
            err
        );
    }
}
