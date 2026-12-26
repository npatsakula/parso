//! The language a description reads, as a regular expression over its
//! text and as the byte tables a `pub const LANG` holds: what `lang;`
//! in a `lexer!` or a `parser!` asks for.
//!
//! A lexer's language is the texts it scans: its tokens and its
//! whitespace in any order. A parser's rules read a context-free
//! language where they are recursive, and its lexer's modes allow fewer
//! texts than its tokens spell; the language said of such a parser is
//! the regular superset of what it reads, the star of its tokens with
//! the whitespace among them. A parser of neither reads exactly what
//! its rules spell: the concatenation of its terminals, the gaps
//! between them filled with the whitespace and the tokens it ignores —
//! a parser skips its whitespace between two tokens and allows it
//! around the whole input, which the concatenation says exactly.

use crate::grammar::{Alt, Grammar, Item, Rule};
use crate::lexer::{Lowered, Then};
use crate::{Error, At};
use parso_core::LangTables;
use parso_core::re::Re;
use std::collections::BTreeMap;

/// The language of a description, as `lang;` emits it: the tables of
/// its language over bytes — the shape a `parso_format::lang::Lang`
/// holds — and whether they are exactly what the description reads.
pub struct Lang {
    /// The tables: state 0 dead, 1 the start.
    pub tables: LangTables,
    /// Whether the tables hold what the description reads and no more;
    /// `false` where they are a superset and no more is known.
    pub exact: bool,
}

/// Why a language cannot be said: its automaton is past what the tables
/// hold, or past the work of compiling it.
fn too_large(at: At) -> Error {
    Error::new(
        at,
        "`lang;` cannot say this language: its automaton is too large for the tables a `LANG` holds",
    )
}

/// The tables of `re`'s language, under the work a description is
/// given: `None` where the automaton is too large or the work past.
fn compiled(at: At, re: &Re<char>) -> Option<LangTables> {
    crate::lexer::bounded(at, || Ok(LangTables::of(re))).ok().flatten()
}

/// Every token and every `ws` of a lowered lexer, as the expressions
/// they are.
fn parts(lowered: &Lowered) -> Vec<Re<char>> {
    let mut parts = Vec::new();
    for mode in &lowered.modes {
        if let Some(ws) = &mode.ws {
            parts.push(ws.re());
        }
        for token in &mode.tokens {
            parts.push(token.expr.re());
        }
    }
    parts
}

/// Whether a lowered lexer is of one mode whose tokens stay in it: a
/// parser of such a lexer is served its tokens the one way, and a
/// lexer of one mode scans the texts its tokens spell.
fn plain(lowered: &Lowered) -> bool {
    lowered.modes.len() == 1 && lowered.modes[0].tokens.iter().all(|token| token.then == Then::Stay)
}

/// The language of a lexer: every text its tokens and its whitespace
/// spell, in any order. A lexer of one mode scans exactly them — the
/// scan never sticks where a token matches, and every text it scans is
/// such a spelling — and one of modes a superset of them, its mode
/// stack allowing fewer texts than its tokens spell together.
pub fn of_lexer(lowered: &Lowered) -> Result<Lang, Error> {
    let at = lowered.pos;
    let (re, exact) = lexer_language(lowered);
    let tables = compiled(at, &re).ok_or_else(|| too_large(at))?;
    Ok(Lang { tables, exact })
}

/// The language of a lexer and whether it is exact: the star of its
/// tokens and its whitespace.
fn lexer_language(lowered: &Lowered) -> (Re<char>, bool) {
    (Re::union_all(parts(lowered)).star(), plain(lowered))
}

/// The language of a parser, of its split grammar and the lowered lexer
/// that split made of its tokens. Its rules map to a regular superset
/// of what the parser reads: without recursion — and over a lexer of
/// one mode — the exact concatenation its rules spell, the gaps between
/// the symbols of every production and around the start filled with the
/// whitespace and the tokens it ignores; with recursion, or over modes,
/// the star of its tokens and its whitespace, `Lang::exact` false.
///
/// The grammar's `lang` says where the language is asked of it; every
/// name its rules say is a rule, a named tier or a token of the lexer,
/// as the halves are checked to hold before this runs.
pub fn of_parser(grammar: &Grammar, lowered: &Lowered) -> Result<Lang, Error> {
    let at = grammar.lang.expect("`lang;` is said of this grammar");
    let (re, exact) = parser_language(grammar, lowered);
    let tables = compiled(at, &re).ok_or_else(|| too_large(at))?;
    Ok(Lang { tables, exact })
}

/// The language of a parser and whether it is exact: the star of its
/// tokens where recursion, or its lexer's modes, keep the exact
/// language from being regular; the concatenation its rules spell,
/// with the gaps, where neither does.
fn parser_language(grammar: &Grammar, lowered: &Lowered) -> (Re<char>, bool) {
    // Recursion, or a lexer of modes: the star of its tokens, the exact
    // language past saying.
    let superset = recursive(grammar) || !plain(lowered);
    let re = match superset {
        true => lexer_language(lowered).0,
        false => Walk::new(grammar, lowered).language(),
    };
    (re, !superset)
}

/// Whether any rule of the grammar names itself, directly or through
/// another rule or one of its named tiers.
fn recursive(grammar: &Grammar) -> bool {
    // The rule a name stands for: a rule by its name, or the rule whose
    // named tier it is.
    let owner = |name: &str| {
        grammar.rules.iter().find_map(|rule| {
            (rule.name == name || rule.tiers.iter().any(|tier| tier.name.as_ref().is_some_and(|named| named.name == name)))
                .then(|| rule.name.as_str())
        })
    };
    for rule in &grammar.rules {
        let mut names = Vec::new();
        for alt in alts(rule) {
            said(&alt.items, &mut names);
        }
        // The rules those names stand for, and the rules theirs stand
        // for: the rule is recursive where it is one of them.
        let mut seen: Vec<&str> = names.iter().filter_map(|name| owner(name)).collect();
        let mut at = 0;
        while let Some(&name) = seen.get(at) {
            at += 1;
            if name == rule.name {
                return true;
            }
            let other = grammar.rules.iter().find(|r| r.name == name).expect("the name is a rule's");
            let mut deeper = Vec::new();
            for alt in alts(other) {
                said(&alt.items, &mut deeper);
            }
            for name in deeper.drain(..).filter_map(|name| owner(&name)) {
                if !seen.contains(&name) {
                    seen.push(name);
                }
            }
        }
    }
    false
}

/// Every production of a rule: its tiers' and its own.
fn alts(rule: &Rule) -> impl Iterator<Item = &Alt> {
    rule.tiers.iter().flat_map(|tier| tier.alts.iter()).chain(rule.alts.iter())
}

/// The names the items say, sugar looked into.
fn said(items: &[Item], out: &mut Vec<String>) {
    for item in items {
        match item {
            Item::Ref(name, _) | Item::Tier(name) => out.push(name.clone()),
            Item::Char(..) | Item::Text(..) | Item::Action(..) => {}
            Item::Opt(inner) | Item::Rep { items: inner, .. } => said(inner, out),
            Item::Group(choices) => choices.iter().for_each(|choice| said(&choice.items, out)),
            Item::Named(_, inner) => said(std::slice::from_ref(&**inner), out),
            Item::Sep { item, sep, .. } => {
                said(item, out);
                said(sep, out);
            }
        }
    }
}

/// The walk of a grammar that is not recursive: the language of its
/// start rule as the concatenation its productions spell, the gap
/// between the symbols of every production and around the start.
struct Walk<'a> {
    grammar: &'a Grammar,
    /// The language of every token of the lexer, by its name.
    tokens: BTreeMap<String, Re<char>>,
    /// What may stand between two tokens: the whitespace, and the
    /// tokens no rule sees.
    gap: Re<char>,
    /// The language of each rule, by its name.
    memo: BTreeMap<String, Re<char>>,
}

impl<'a> Walk<'a> {
    fn new(grammar: &'a Grammar, lowered: &Lowered) -> Walk<'a> {
        let mut tokens = BTreeMap::new();
        for mode in &lowered.modes {
            for token in &mode.tokens {
                tokens.insert(token.name.clone(), token.expr.re());
            }
        }
        let mut gaps = Vec::new();
        if let Some(ws) = &lowered.modes[0].ws {
            gaps.push(ws.re());
        }
        for ignored in &grammar.ignores {
            if let Some(re) = tokens.get(&ignored.name) {
                gaps.push(re.clone());
            }
        }
        Walk { grammar, tokens, gap: Re::union_all(gaps).star(), memo: BTreeMap::new() }
    }

    /// The language of the grammar: the start rule's, the gap around it.
    fn language(&mut self) -> Re<char> {
        let start = self.grammar.start.as_ref().expect("a checked grammar has a start");
        let rule = self
            .grammar
            .rules
            .iter()
            .find(|rule| rule.name == start.name)
            .expect("the start names a rule");
        let re = self.rule(rule);
        self.gap.clone().concat(re).concat(self.gap.clone())
    }

    /// The rule a name stands for, where it is a rule by its name.
    fn rule_of(&self, name: &str) -> Option<&'a Rule> {
        self.grammar.rules.iter().find(|rule| rule.name == name)
    }

    /// Where a named tier stands among its rule's tiers.
    fn tier_at(&self, name: &str) -> Option<(&'a Rule, usize)> {
        self.grammar.rules.iter().find_map(|rule| {
            rule.tiers
                .iter()
                .position(|tier| tier.name.as_ref().is_some_and(|named| named.name == name))
                .map(|at| (rule, at))
        })
    }

    /// The language of a name: a named tier's — that tier and
    /// everything tighter of its rule — a rule's, or a token's.
    fn named(&mut self, name: &str) -> Option<Re<char>> {
        if let Some((rule, from)) = self.tier_at(name) {
            let alts: Vec<Alt> = rule.tiers[from..].iter().flat_map(|tier| tier.alts.iter().cloned()).chain(rule.alts.iter().cloned()).collect();
            return Some(self.alts(&alts));
        }
        self.rule_of(name).map(|rule| self.rule(rule)).or_else(|| self.tokens.get(name).cloned())
    }

    /// The language of a rule: every production of its tiers and of
    /// itself. No rule is recursive, so every name a production says is
    /// worked out before this one is asked of.
    fn rule(&mut self, rule: &'a Rule) -> Re<char> {
        if let Some(re) = self.memo.get(&rule.name) {
            return re.clone();
        }
        let mut language = Vec::new();
        for alt in alts(rule) {
            language.push(self.items(&alt.items));
        }
        let re = Re::union_all(language);
        self.memo.insert(rule.name.clone(), re.clone());
        re
    }

    /// The language of a row of symbols: the symbols', the gap between
    /// them.
    fn alts(&mut self, alts: &[Alt]) -> Re<char> {
        let mut language = Vec::with_capacity(alts.len());
        for alt in alts {
            language.push(self.items(&alt.items));
        }
        Re::union_all(language)
    }

    fn items(&mut self, items: &[Item]) -> Re<char> {
        let mut parts: Vec<Re<char>> = Vec::with_capacity(2 * items.len());
        for item in items {
            if matches!(item, Item::Action(..)) {
                continue;
            }
            if !parts.is_empty() {
                parts.push(self.gap.clone());
            }
            parts.push(self.item(item));
        }
        Re::concat_all(parts)
    }

    fn item(&mut self, item: &Item) -> Re<char> {
        match item {
            // An exact terminal is its token: the text a rule wrote, as
            // the lexer reads it.
            Item::Char(c, _) => match self.grammar.terminals.iter().find(|t| t.exact == *c) {
                Some(terminal) => self.tokens.get(&terminal.token.name).cloned().unwrap_or_else(|| Re::sym(*c)),
                None => Re::sym(*c),
            },
            Item::Ref(name, _) => self.named(name).unwrap_or_else(|| Re::Empty),
            // A tier of a lowered grammar: its rule's language stands
            // for it, a superset of the tier's and what is tighter.
            Item::Tier(name) => self.named(name.split('$').next().unwrap_or(name)).unwrap_or_else(|| Re::Empty),
            Item::Text(text, _) => Re::string(text.chars()),
            Item::Action(..) => Re::Eps,
            Item::Opt(inner) => self.items(inner).opt(),
            Item::Rep { items: inner, plus } => {
                let body = self.items(inner);
                let rep = body.clone().concat(self.gap.clone().concat(body).star());
                if *plus { rep } else { rep.opt() }
            }
            Item::Group(choices) => {
                let mut language = Vec::with_capacity(choices.len());
                for choice in choices {
                    language.push(self.items(&choice.items));
                }
                Re::union_all(language)
            }
            Item::Named(_, inner) => self.item(inner),
            // `x s x s …` — and an `s` after the last x where one may
            // trail — the gap standing between an item and a separator
            // as between two symbols.
            Item::Sep { item, sep, plus, trailing } => {
                let (body, between) = (self.items(item), self.items(sep));
                let more = Re::concat_all([self.gap.clone(), between.clone(), self.gap.clone(), body.clone()]).star();
                let mut re = body.concat(more);
                if *trailing {
                    re = re.concat(Re::concat_all([self.gap.clone(), between]).opt());
                }
                match *plus {
                    true => re,
                    false => re.opt(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{Tokens, split};
    use crate::text;

    /// A parser's split and the lowered lexer the split made of its
    /// tokens.
    fn parser(src: &str) -> (crate::parser::Split, crate::lexer::Lowered) {
        let parser = text::parser(src).expect("the parser is read");
        let split = split(&parser).expect("the parser splits");
        let Tokens::Text(model) = &split.tokens else { panic!("a lexer of text") };
        let lowered = model.lower().expect("the lexer lowers");
        (split, lowered)
    }

    /// The language of a parser's text, as an expression, with whether
    /// it is exact.
    fn language(src: &str) -> (Re<char>, bool) {
        let (split, lowered) = parser(src);
        parser_language(&split.grammar, &lowered)
    }

    #[test]
    fn the_rules_of_no_recursion_spell_the_exact_language() {
        let (re, exact) = language(
            "stamp { \
                 ws = [' ']; \
                 Num = ['0'..='9']; Minus = \"-\"; T = \"T\"; Colon = \":\"; Z = \"Z\"; \
                 comment \"/*\" \"*/\"; \
                 lang; \
                 start stamp; \
                 rule stamp { \
                     Num Num Num Num Minus Num Num Minus Num Num T Num Num Colon Num Num Colon Num Num Z = \"stamp\", \
                 } \
             }",
        );
        assert!(exact);
        assert!(re.matches("0000-00-00T00:00:00Z".chars()));
        assert!(re.matches("2026-11-22T10:00:00Z".chars()));
        // The gap: whitespace around the whole and between the tokens,
        // and the comment no rule sees.
        assert!(re.matches(" 0000-00-00T00:00:00Z ".chars()));
        assert!(re.matches("0000-00-00 /* a comment */ T00:00:00Z".chars()));
        assert!(re.matches("00 00-00-00T00:00:00Z".chars()));
        assert!(!re.matches("0000-00-00T00:00:00".chars()));
        assert!(!re.matches("0000-00-00".chars()));
        assert!(!re.matches("".chars()));
    }

    #[test]
    fn a_recursive_rule_is_the_star_of_its_tokens() {
        let (re, exact) = language(
            "list { \
                 ws = [' ']; \
                 Num = ['0'..='9']+; Comma = \",\"; \
                 lang; \
                 start list; \
                 rule list { Num = \"one\", list Comma Num = \"more\", } \
             }",
        );
        assert!(!exact);
        // The star holds the empty text and the whitespace alone: it is
        // a superset of what the parser reads, which needs a `Num`.
        assert!(re.matches("1".chars()));
        assert!(re.matches("1, 2 ,3".chars()));
        assert!(re.matches("".chars()));
        assert!(!re.matches("1;".chars()));
    }

    #[test]
    fn a_lexer_of_modes_is_a_superset() {
        let (re, exact) = language(
            "str { \
                 ws = [' ']; \
                 Word = ['a'..='z']+; Quote = '\"' => push text; \
                 mode text { Chars = ['a'..='z' '0'..='9']+; End = '\"' => pop; } \
                 lang; \
                 start all; \
                 rule all { Word = \"word\", Quote Chars* End = \"text\", } \
             }",
        );
        assert!(!exact);
        // The tokens of every mode, the whitespace among them: what
        // the mode stack allows is less, and only that is known.
        assert!(re.matches("word \"a b\" word".chars()));
        assert!(re.matches("word\"ab\"word".chars()));
        assert!(re.matches("".chars()));
        assert!(!re.matches("1;".chars()));
    }

    #[test]
    fn the_language_of_a_lexer_is_the_texts_it_scans() {
        let lexer = text::lexer("L { ws = [' ']; A = ['a' 'b']+; C = 'c'; }").expect("the lexer is read");
        let lowered = lexer.lower().expect("the lexer lowers");
        let (re, exact) = lexer_language(&lowered);
        assert!(exact);
        assert!(re.matches("ab ba c".chars()));
        assert!(re.matches("".chars()));
        assert!(re.matches("c abab".chars()));
        assert!(!re.matches("d".chars()));
    }

    #[test]
    fn repetition_inserts_gap_between_items() {
        let (re, exact) = language(
            "rep { \
                 ws = [' ']; \
                 A = 'a'; \
                 lang; \
                 start s; \
                 rule s { A+ = \"as\" } \
             }",
        );
        assert!(exact);
        assert!(re.matches("a a a".chars()));
        assert!(re.matches("aaa".chars()));
        assert!(!re.matches("a!a".chars()));
    }

    #[test]
    fn fold_keyword_taken_out_is_case_insensitive() {
        let p = text::parser(
            "fold_kw { \
                 keywords; \
                 ws = [' ']; \
                 Select = \"SeLeCt\"i; \
                 Word = ['a'..='z']+; \
                 start s; \
                 rule s { Select Word = \"sel\" } \
             }",
        )
        .expect("parser builds");
        let crate::parser::Tokens::Text(lexer) = &p.tokens else {
            panic!("expected text lexer");
        };
        let lowered = lexer.lower().expect("lexer lowers");
        let names: Vec<&str> = lowered.modes[0].tokens.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"Select"), "{names:?}");
        assert!(names.contains(&"Word"), "{names:?}");
        let built = lowered.build();
        assert!(built.is_ok(), "folded keyword lexer must build cleanly: {:?}", built.err());
    }

    #[test]
    fn non_ascii_use_alias_capitalizes_safely() {
        let base = text::parser(
            "base { \
                 ws = [' ']; \
                 A = 'a'; \
                 start a; \
                 rule a { A = \"one\" } \
             }",
        )
        .expect("base builds");
        let outer = text::parser_with(
            "outer { \
                 use base as α; \
                 ws = [' ']; \
                 start s; \
                 rule s { α_a = \"wrap\" } \
             }",
            &|path| if path == "base" { Some(base.clone()) } else { None },
        )
        .expect("non-ascii alias parses without panic");
        assert!(outer.grammar.rules.iter().any(|r| r.name == "α_a"));
    }

    #[test]
    fn regression_dsl_lang_action_include_budget_and_directives() {
        // `lang;` ignores `@action` items instead of failing or treating them as symbols.
        let (re, exact) = language(
            "act_lang { \
                 ws = [' ']; \
                 A = 'a'; B = 'b'; \
                 lang; \
                 start s; \
                 rule s { A @mark B = \"ab\" } \
             }",
        );
        assert!(exact);
        assert!(re.matches("a b".chars()));
        assert!(!re.matches("a".chars()));

        // EBNF omits `@action` without corrupting spacing or arity.
        let act_parser = text::parser(
            "act_ebnf { \
                 ws = [' ']; \
                 A = 'a'; B = 'b'; \
                 start s; \
                 rule s { A @mark B = \"ab\" } \
             }",
        )
        .expect("action parser builds");
        let ebnf = crate::ebnf::parser(&act_parser);
        assert!(ebnf.contains("A B"), "unexpected ebnf:\n{ebnf}");
        assert!(!ebnf.contains("mark"), "unexpected ebnf:\n{ebnf}");

        // `Parser::include()` does not merge non-main mode tokens into parent's token.
        let child = text::parser(
            "child { \
                 ws = [' ']; \
                 X = 'x'; \
                 Open = '{' => push inner; \
                 mode inner { \
                     X = 'x'; \
                     Close = '}' => pop; \
                 } \
                 start c; \
                 rule c { X = \"x\", Open inner:X Close = \"wrap\", } \
             }",
        )
        .expect("child parser builds");
        let parent = text::parser(
            "parent { \
                 ws = [' ']; \
                 X = 'x'; \
                 start p; \
                 rule p { X = \"x\", c_c = \"child\", } \
             }",
        )
        .expect("parent parser builds");
        let merged = parent.include("c", crate::At::default(), &child, None).expect("include succeeds");
        let crate::parser::Tokens::Text(ref lex) = merged.tokens else { panic!("text lexer") };
        assert!(lex.tokens.iter().any(|t| t.name == "X"), "parent keeps X");
        assert!(lex.tokens.iter().any(|t| t.name == "CX"), "child shared mode token stays unmerged as CX");
        assert!(lex.modes.iter().any(|m| m.tokens.iter().any(|t| t.name == "CX")));

        // Conflicting labels are rejected.
        let dup_label = text::parser(
            "dl { \
                 ws = [' ']; \
                 X = 'x'; \
                 label X = \"one\"; \
                 label X = \"two\"; \
                 start s; \
                 rule s { X = \"x\" } \
             }",
        );
        assert!(dup_label.unwrap_err().message.contains("conflicting labels"));

        // `{0}` nesting stays bounded by the size budget and empty range `{5..=2}` is rejected.
        let nested_zero = format!("z {{ {} 'a' {} }}", "(".repeat(20), "){0}".repeat(20));
        assert!(text::lexer(&nested_zero).and_then(|l| l.lower()).is_err(), "deep {{0}} nesting must fail budget");
        let bad_range = "r { A = 'a'{5..=2}; }";
        let err = text::lexer(bad_range).and_then(|l| l.lower()).unwrap_err();
        assert!(err.message.contains("empty"), "{err:?}");

        // Duplicate `ast;`, `choose`/`skip` in extension, and inconsistent inline `ignore` are rejected.
        assert!(text::parser("d { ws = [' ']; A = 'a'; ast; ast; start s; rule s { A = \"a\" } }").is_err());
        assert!(text::extension("e { choose rule s { A = \"a\" } }").is_err());
        assert!(text::extension("e { skip s; rule s { A = \"a\" } }").is_err());
        let bad_ignore = text::parser(
            "bi { \
                 ws = [' ']; \
                 ignore Note = 'n'; \
                 Open = '{' => push m; \
                 mode m { Note = 'n'; Close = '}' => pop; } \
                 start s; \
                 rule s { Open Close = \"s\" } \
             }",
        );
        assert!(bad_ignore.is_err(), "inconsistent inline ignore across modes must be rejected");
    }

    #[test]
    fn statement_level_recovery_collects_multiple_errors_and_suppresses_let_cascade() {
        use crate::tree;

        // Text lexer: broken `let`, valid token using broken `let` (suppressed),
        // valid token, and a second broken token.
        let src = "L { ws = [' ']; let d = ; A = d+; B = ['a'..='z']+; C = | ; }";
        let trees = tree::trees(src).unwrap();
        let (model, errs) = text::lexer_recover(&trees, At { at: src.len() as u32, source: 0 });
        assert_eq!(errs.len(), 2, "expected 2 errors (no cascade for broken let), got {errs:?}");
        let lex = model.expect("partial lexer returned");
        assert!(lex.tokens.iter().any(|t| t.name == "A"));
        assert!(lex.tokens.iter().any(|t| t.name == "B"));

        // Byte lexer: broken `let`, suppressed ref, valid token, second error.
        let bsrc = "bytes B { let p = ; A = p 0x01; C = 0x02; D = 0x90 items(u12); end End; }";
        let btrees = tree::trees(bsrc).unwrap();
        let (bmodel, berrs) = text::bytes_recover(&btrees, At { at: bsrc.len() as u32, source: 0 });
        assert_eq!(berrs.len(), 2, "expected 2 byte lexer errors, got {berrs:?}");
        let blex = bmodel.expect("partial byte lexer returned");
        assert!(blex.tokens.iter().any(|t| t.name == "C"));
        assert!(blex.end.is_some());

        // Grammar: bad directive, valid rule, bad rule, second valid rule.
        let gsrc = "G { tokens t; bogus; start a; rule a { A = \"a\", } rule b { } rule c { C = \"c\", } }";
        let gtrees = tree::trees(gsrc).unwrap();
        let (gmodel, gerrs) = text::grammar_recover(&gtrees, At { at: gsrc.len() as u32, source: 0 });
        assert_eq!(gerrs.len(), 2, "expected 2 grammar errors, got {gerrs:?}");
        let g = gmodel.expect("partial grammar returned");
        assert!(g.rules.iter().any(|r| r.name == "a"));
        assert!(g.rules.iter().any(|r| r.name == "c"));

        // Parser: errors in BOTH lexer half and grammar half reported together.
        let psrc = "P { ws = [' ']; A = | ; B = 'b'; start r; bogus; rule r { B = \"b\", } }";
        let ptrees = tree::trees(psrc).unwrap();
        let (pmodel, perrs) = text::parser_recover(&ptrees, At { at: psrc.len() as u32, source: 0 }, &|_| None);
        assert_eq!(perrs.len(), 2, "expected 1 lexer + 1 grammar error, got {perrs:?}");
        let p = pmodel.expect("partial parser returned");
        assert!(p.grammar.rules.iter().any(|r| r.name == "r"));
    }
}
