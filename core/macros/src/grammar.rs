//! ---------------------------------------------------------------------
//! The `grammar!` DSL: cfg rules over `lexer!` token names, checked at
//! compile time.
//!
//! ```ignore
//! parso::grammar! {
//!     calc {
//!         tokens kind;            // the module a `lexer!` emitted
//!         start expr;
//!         label Int = "a number";
//!         rule expr { term '+' expr = "add",  term = "one" }
//!     }
//! }
//! ```
//!
//! Terminals are char literals (`'+'` → `Sym::Exact`) or identifiers:
//! rule names resolve to `Sym::NonTerm`, anything else to
//! `Sym::Payload(name)` — the token is proven to exist by the marker
//! type `lexer!` emits. Sugar: `[ x ]` optional, `( … )*` / `( … )+`
//! repetition and `( a | b )` groups — each wraps in a fresh
//! nonterminal (`empty`/`some`, `one`/`more`, `alt0`/`alt1`…). A bare
//! symbol takes the postfix directly (`x*`, `x+`, `x?`) and a group
//! takes `?` too. `sep(x, ',')` is items with a separator between them
//! and none after the last, `sep1` the same with at least one item:
//! the list is one fresh nonterminal (`empty`/`some`) and what follows
//! its first item another (`empty`/`more`). Every
//! alternative names its production; the node is the rule. `Grammar`
//! construction, validation and LR promotion all run here in the macro:
//! failures become compile errors at the offending rule.
//!
//! **The ambiguity stance** (the original's `contextFree`, and the
//! stance the design note demands: reject, never silently resolve):
//! the DSL is the strict tier. An LR(1)-conflict-free promotion is
//! itself an unambiguity proof — those grammars pay nothing more.
//! A grammar that derives no terminal string is a compile error (the
//! exact productivity fixed point — an LR-promotable grammar can
//! still be useless). Anything the promotion declines must pass the
//! noncanonical test (`parso_core::nu`), a proof reaching past LR(1).
//! Whatever no proof clears is a compile error, naming a witness string
//! when the search finds one and the unresolved conflict when it does
//! not; a clean bounded search is not acceptance. The core `Grammar` with its forest
//! engine remains the permissive tier — ambiguity surfaced as a
//! multi-parse, never ordered away — for callers that want it.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};

use parso_dsl::grammar::{By, Item as SeqItem, Named, NEXT_TIER};

use crate::abi::KindAbi;
use crate::bridge::{token_kind, token_queries};
use crate::dump::{dumping, explaining};
use crate::lexer::dsl_const;
use crate::paths::resolve_runtime;
use crate::spans::Spans;
use crate::{ast, descent, file, lr_arms, reader, semantics, steps, stub, Refused};

pub(crate) struct GrammarInput {
    name: Ident,
    /// `ast;` — the grammar gets a tree in types of its own, which a
    /// `parser!` has always (see `by_parser`).
    pub(crate) ast: Option<proc_macro2::Span>,
    /// `semantics;` — the grammar gets a `Semantics` trait of its own,
    /// a type per rule, group and positioned action, and a method per
    /// production or action, which a user implements.
    pub(crate) semantics: Option<proc_macro2::Span>,
    /// Written as a `parser!`, which has no tree but the tables'.
    pub(crate) by_parser: bool,
    /// Written as a `parser!` over a byte lexer (`pub bytes Name { ... }`).
    pub(crate) is_bytes: bool,
    /// `reader;`: a cursor of the grammar's own for a reader by hand.
    pub(crate) reader: Option<proc_macro2::Span>,
    /// The grammar as it is written, which `parso-dsl` lowers and
    /// checks: every other field of the emission is read of this,
    /// named by where it stood.
    pub(crate) model: parso_dsl::grammar::Grammar,
    pub(crate) spans: Spans,
    /// For a parser's grammar, what each exact terminal stands for, as
    /// an error shows it.
    pub(crate) spelling: Vec<(char, String)>,
}

impl Parse for GrammarInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut spans = Spans::default();
        let model = spans.read(input.parse()?, parso_dsl::text::grammar_in)?;
        Ok(GrammarInput::of(model, spans))
    }
}

impl GrammarInput {
    /// What the emission reads of a grammar as `parso-dsl` read it.
    pub(crate) fn of(model: parso_dsl::grammar::Grammar, spans: Spans) -> GrammarInput {
        GrammarInput {
            name: spans.ident(&model.name, model.pos),
            ast: model.ast.map(|at| spans.span(at)),
            semantics: model.semantics.map(|at| spans.span(at)),
            reader: model.reader.map(|at| spans.span(at)),
            by_parser: false,
            is_bytes: false,
            spelling: Vec::new(),
            model,
            spans,
        }
    }
}

/// The first place each name in `items` is written, sugar looked into.
fn collect_ref_spans(items: &[SeqItem], spans: &Spans, out: &mut Vec<(String, proc_macro2::Span)>) {
    for item in items {
        match item {
            SeqItem::Char(..) | SeqItem::Tier(_) | SeqItem::Text(..) | SeqItem::Action(..) => {}
            SeqItem::Ref(id, pos) => {
                if !out.iter().any(|(n, _)| id == n) {
                    out.push((id.clone(), spans.span(*pos)));
                }
            }
            SeqItem::Opt(inner) | SeqItem::Rep { items: inner, .. } => collect_ref_spans(inner, spans, out),
            SeqItem::Group(alts) => alts.iter().for_each(|alt| collect_ref_spans(&alt.items, spans, out)),
            SeqItem::Named(_, inner) => collect_ref_spans(std::slice::from_ref(&**inner), spans, out),
            SeqItem::Sep { item, sep, .. } => {
                collect_ref_spans(item, spans, out);
                collect_ref_spans(sep, spans, out);
            }
        }
    }
}

/// What a grammar's expansion gave: the module it emitted, and its LR(1)
/// tables written out where a `parser!` asks them of it (see `handle`).
pub(crate) struct GrammarOut {
    /// `pub mod … { … }`, the whole emitted module.
    pub(crate) module: TokenStream2,
    /// The LR(1) tables, encoded as `parso_dsl::baked` has them, where
    /// the grammar was asked to keep them.
    pub(crate) tables: Option<String>,
}

/// `grammar!` on tokens, which a test can make.
pub(crate) fn grammar_tokens(raw: TokenStream2) -> TokenStream2 {
    grammar_stayed(raw).unwrap_or_else(|refused| refused.out)
}

/// `grammar!` on tokens: the expansion, or its refusal with the names
/// kept (see `stub`) — what `file` expands of a description's own
/// file, too.
pub(crate) fn grammar_stayed(raw: TokenStream2) -> Result<TokenStream2, Refused> {
    if let Some(out) = file::expand(&raw, file::Kind::Grammar, grammar_stayed_in) {
        return Ok(out);
    }
    grammar_stayed_in(raw, true)
}

pub(crate) fn grammar_stayed_in(raw: TokenStream2, emit_hover: bool) -> Result<TokenStream2, Refused> {
    let runtime = resolve_runtime().ok();
    let hover = if emit_hover {
        runtime
            .as_ref()
            .map(|rt| crate::hover::emit(&raw, crate::hover::Kind::Grammar, rt))
            .unwrap_or_default()
    } else {
        TokenStream2::new()
    };
    let mut spans = Spans::default();
    let (model, errs) = spans.read_recover(raw.clone(), parso_dsl::text::grammar_recover);
    let make_stub = |m: Option<&parso_dsl::grammar::Grammar>| {
        let Some((_, name, body)) = crate::head::head(raw.clone()) else {
            return TokenStream2::new();
        };
        stub::grammar_stub(&name, m, &body, false, false, runtime.as_ref()).module
    };
    if let Some(err) = errs {
        let mut refused = Refused::from(err);
        let stub = make_stub(model.as_ref());
        refused.stayed = quote! { #stub #hover };
        refused.out.extend(refused.stayed.clone());
        return Err(refused);
    }
    let parsed = GrammarInput::of(model.expect("no errors implies model"), spans);
    let stub_model = parsed.model.clone();
    match expand_grammar(parsed, false, None) {
        Ok(out) => {
            let mut module = out.module;
            module.extend(hover);
            Ok(module)
        }
        Err(mut refused) => {
            let stub = make_stub(Some(&stub_model));
            refused.stayed = quote! { #stub #hover };
            refused.out.extend(refused.stayed.clone());
            Err(refused)
        }
    }
}

pub(crate) fn expand_grammar(
    parsed: GrammarInput,
    tables: bool,
    lexer: Option<&KindAbi>,
) -> Result<GrammarOut, Refused> {
    let runtime = resolve_runtime()?;
    // What the grammar lowers to, and what is refused of it before the
    // engine sees it: its tiers, its start, a rule twice or out of
    // reach, `skip` and `choose` of a rule and once, the scanner↔parser
    // bridge's vocabulary — each where a handle refuses it too, in the
    // same words.
    let lowered = parsed.model.lower().map_err(|e| parsed.spans.error(&e))?;
    // The emission's read of the grammar as `parso-dsl` read it: each
    // name by where it stood, which is what an error points at.
    let ident = |named: &Named| parsed.spans.ident(&named.name, named.pos);
    let tokens_path = parsed.model.tokens.as_ref().map(|path| {
        let span = parsed.spans.span(path.pos);
        let tokens: TokenStream2 = path.name.parse().expect("a path read is tokens");
        let tokens = tokens.into_iter().map(|mut token| {
            token.set_span(span);
            token
        });
        syn::parse2(tokens.collect()).expect("a path read is a path")
    });
    let start = parsed
        .model
        .start
        .as_ref()
        .map(|n| parsed.spans.ident(&n.name, n.pos))
        .expect("a lowered grammar has its start");
    let (labels, token_labels) = (&parsed.model.labels, &parsed.model.token_labels);
    // `terminal '<char>' = <Variant>;` — the exact-terminal side of
    // the scanner↔parser bridge. PRESENCE-GATED discipline: zero
    // declarations keep today's linkage (payload markers only);
    // any declaration opts the whole grammar into closure checks.
    let terminals: Vec<(char, Ident)> = parsed
        .model
        .terminals
        .iter()
        .map(|t| (t.exact, ident(&t.token)))
        .collect();
    // `skip rule;`: rules that get a recognizer of their own; `choose
    // rule;`: rules whose choice of production readers ask for; `ignore
    // Token;`: tokens the lexer makes and no rule sees, comments, taken
    // out before the tree's parse.
    let (skips, chooses, ignores): (Vec<Ident>, Vec<Ident>, Vec<Ident>) = (
        parsed.model.skips.iter().map(ident).collect(),
        parsed.model.chooses.iter().map(ident).collect(),
        parsed.model.ignores.iter().map(ident).collect(),
    );
    // `nesting N;`: how deep the tree may be, past which a parse is
    // refused where it would be dropped that deep; `tables;`: the LR
    // tables walked as data whatever their size, where a grammar of
    // few states is otherwise a `match` a state; `ast spans;`: each
    // node of the tree carries where it stood; `steps;`: the
    // productions as positions a reader moves through.
    let (nesting, walked, ast_spans, steps) = (
        parsed.model.nesting.limit(None),
        parsed.model.tables,
        parsed.model.ast_spans,
        parsed.model.steps.map(|at| parsed.spans.span(at)),
    );
    // Where each production's label is first said, tiers before the
    // rest of a rule: the span of its `Prod` variant.
    let mut label_spans: Vec<(String, Span)> = Vec::new();
    for rule in &parsed.model.rules {
        for alt in rule
            .tiers
            .iter()
            .flat_map(|tier| &tier.alts)
            .chain(&rule.alts)
        {
            if !alt.label.is_empty() && !label_spans.iter().any(|(label, _)| *label == alt.label) {
                label_spans.push((alt.label.clone(), parsed.spans.span(alt.pos)));
            }
        }
    }
    let (rows, token_refs, strict_bridge) =
        (&lowered.rows, &lowered.token_refs, lowered.strict_bridge);
    // The tokens of the lexer beside it, where the macro knows them: a
    // name of none is refused here, in words, and not by what the
    // emission asks of the lexer's module.
    if let Some(lexer) = lexer
        && let Some(e) = parsed.model.unknown(&lexer.names)
    {
        return Err(parsed.spans.error(&e).into());
    }

    // Compile-time construction: the same engine the runtime uses.
    use parso_core::cfg::Sym;
    let start_str = start.to_string();
    // The ambiguity stance: what no proof clears is a COMPILE ERROR,
    // in `parso-dsl`'s words — one call (`Lowered::prove`): the grammar
    // built and checked, the LR(1) construction run once, the
    // certificate, the refusal.
    let dump = dumping();
    if explaining()
        && let Ok(report) = parso_dsl::report::grammar(&parsed.model, &parsed.spelling)
    {
        eprint!("{report}");
    }
    // A tree or a semantics folded from the tables' tape wants the tables.
    let by = match (parsed.ast, parsed.semantics) {
        (Some(_), _) => By::Tables(match parsed.by_parser {
            true => "a `parser!` builds its tree by LR(1) tables only",
            false => "a `grammar!` without `ast` parses it by the forest engine",
        }),
        (None, Some(_)) => By::Tables(match parsed.by_parser {
            true => "a `parser!` runs its semantics by LR(1) tables only",
            false => "a `grammar!` without `semantics` parses it by the forest engine",
        }),
        (None, None) => By::Forest,
    };
    let proven = match lowered.prove(&parsed.model, &parsed.spelling, by) {
        Ok(proven) => proven,
        Err(unproven) => return Err(parsed.spans.error(&unproven.error).into()),
    };
    let start_nt = start_str.as_str();
    // The parse plan, of the grammar as proved.
    let plan = proven.plan();
    if dump {
        // What one token decides top-down, beside the verdict below.
        // Nonterminals print in name order here: this grammar is the
        // macro's own, over strings.
        eprint!("grammar {}: {}", parsed.name, plan.dump());
    }
    match &proven.certificate {
        parso_core::nu::Certificate::Lr1 if dump => {
            eprintln!(
                "grammar {}: LR(1)-clean — unambiguous by construction",
                parsed.name
            );
        }
        parso_core::nu::Certificate::Noncanonical { lookahead } if dump => {
            eprintln!(
                "grammar {}: not LR(1); proven unambiguous by the \
                 noncanonical test with {lookahead} lookahead — the \
                 forest engine serves this grammar",
                parsed.name
            );
        }
        _ => {}
    }
    // The LR(1) tables, the proof's own: the direct tier's. A tier's step
    // to the next makes nothing, so the tables do it in none.
    let lr = proven.tables().map(|lr| lr.without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER)));

    // ---- the typed vocabulary --------------------------------------
    // One enum for the node AND nonterminal namespaces (they coincide:
    // every row's node IS its nt — plain rules and sugar both lower
    // to `(nt, nt, …)`), one for the productions. The matched
    // vocabulary stops being strings: consumers match variants, a
    // renamed rule or prod is a compile error, and no fall-through
    // can quietly swallow a check. `Pn` (payload names) STAYS
    // `&'static str` — its seam to the lexer is already proved (the
    // marker types + the runtime bridge). Variants keep the DSL's
    // spelling (`$` sanitized); `Display` renders the original, so no
    // error message moves. The runtime is already generic over these
    // params (`Grammar<Ex, Pn, Nt, Pr, Nd>`) — the macro now
    // instantiates with types instead of strings; core's string
    // instantiation stays the floor for hand-built grammars.
    // A variant carries the span of what named it in the DSL, a rule's
    // name or a production's label, so an editor goes from `Node::value`
    // or `Prod::array` to where the grammar says it. Names the sugar
    // makes up have none and stay at the call.
    let vocab = |names: &mut Vec<(proc_macro2::Ident, String)>,
                     orig: &str,
                     span: Option<proc_macro2::Span>|
     -> syn::Result<()> {
        if names.iter().any(|(_, o)| o == orig) {
            return Ok(());
        }
        let Some(mut v) = variant_of(orig) else {
            return Err(syn::Error::new(span.unwrap_or_else(|| parsed.name.span()), format!("`{orig}` names no variant")));
        };
        if let Some(span) = span {
            v.set_span(span);
        }
        if let Some((_, other)) = names
            .iter()
            .find(|(id, _)| *id == v)
        {
            return Err(syn::Error::new(
                parsed.name.span(),
                format!(
                    "`{orig}` and `{other}` share the variant `{v}` — \
                     the typed vocabulary is the proof surface, rename \
                     one"
                ),
            ));
        }
        names.push((v, orig.to_string()));
        Ok(())
    };
    let mut node_vocab: Vec<(proc_macro2::Ident, String)> = Vec::new();
    let mut prod_vocab: Vec<(proc_macro2::Ident, String)> = Vec::new();
    for (_, nt, _, _) in rows {
        let span = lowered.rules.iter().find(|(r, _, _)| r == nt).map(|(_, pos, _)| parsed.spans.span(*pos));
        vocab(&mut node_vocab, nt, span)?;
    }
    for (_, _, prod, _) in rows {
        if let Some(p) = prod
            && let Err(e) = vocab(
                &mut prod_vocab,
                p,
                label_spans.iter().find(|(l, _)| l == p).map(|(_, s)| *s),
            )
        {
            return Err(e.into());
        }
    }
    let node_of = |name: &str| -> &proc_macro2::Ident {
        &node_vocab
            .iter()
            .find(|(_, o)| o == name)
            .expect("every row's nt entered the vocabulary")
            .0
    };

    // Emission.
    let module = crate::head::module_ident(&parsed.name, true)?;
    // A row's node is its nonterminal, by construction (see the vocabulary
    // note); the row said in its parts, the quote's repetition taking them
    // in lockstep with the row's symbols one level in.
    let node_code: Vec<TokenStream2> = rows.iter().map(|(_, nt, _, _)| {
        let nv = node_of(nt);
        quote! { Node::#nv }
    }).collect();
    let prod_code: Vec<TokenStream2> = rows.iter().map(|(_, _, prod, _)| match prod {
        Some(p) => {
            let pv = &prod_vocab
                .iter()
                .find(|(_, o)| o == p)
                .expect("every prod entered the vocabulary")
                .0;
            quote! { ::core::option::Option::Some(Prod::#pv) }
        }
        None => quote! { ::core::option::Option::None },
    }).collect();
    let sym_code: Vec<Vec<TokenStream2>> = rows
        .iter()
        .map(|(_, _, _, syms)| {
            syms.iter().map(|s| match s {
                Sym::Exact(c) => quote! { #runtime::cfg::Sym::Exact(#c) },
                Sym::Payload(p) => quote! { #runtime::cfg::Sym::Payload(#p) },
                Sym::NonTerm(n) => {
                    let v = node_of(n);
                    quote! { #runtime::cfg::Sym::NonTerm(Node::#v) }
                }
            }).collect()
        })
        .collect();
    let node_variants = node_vocab.iter().map(|(v, _)| quote! { #v });
    let prod_variants = prod_vocab.iter().map(|(v, _)| quote! { #v });
    let node_display = node_vocab.iter().map(|(v, o)| {
        quote! { Self::#v => f.write_str(#o), }
    });
    let prod_display = prod_vocab.iter().map(|(v, o)| {
        quote! { Self::#v => f.write_str(#o), }
    });
    let start_variant = node_of(&start.to_string());
    let label_arms = labels.iter().map(|(c, text)| {
        quote! { #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Exact(#c)) => ::std::format!("{}", #text), }
    });
    // Where each token a rule names is first written. What is emitted
    // to ask the lexer's module for it carries that span, so a name the
    // lexer doesn't have is an error under the name and not under the
    // whole `grammar!`, and an editor goes from it to the token.
    let mut ref_spans: Vec<(String, proc_macro2::Span)> = Vec::new();
    for alts in lowered.rules.iter().map(|(_, _, alts)| alts).chain(lowered.tiers.iter().map(|(_, _, alts)| alts)) {
        for (items, _) in alts {
            collect_ref_spans(items, &parsed.spans, &mut ref_spans);
        }
    }
    let token_span = |name: &str| match terminals.iter().find(|(_, id)| *id == name) {
        Some((_, id)) => id.span(),
        None => ref_spans.iter().find(|(n, _)| n == name).map_or_else(Span::call_site, |(_, s)| *s),
    };
    let token_label_arms = token_labels.iter().map(|(name, text)| {
        quote! { #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Payload(#name)) => ::std::format!("{}", #text), }
    });
    // A label of a rule's name is the words an error says it in.
    let rule_label_arms = token_labels
        .iter()
        .map(|(name, text)| quote! { #name => ::core::option::Option::Some(#text), });
    let ref_span = |name: &str| {
        ref_spans
            .iter()
            .find(|(n, _)| n == name)
            .map_or_else(Span::call_site, |(_, s)| *s)
    };
    // Each token the grammar names, asked of the lexer once.
    let token_markers: Vec<_> = match tokens_path.as_ref() {
        Some(path) => {
            let mut names: Vec<(String, Span)> = Vec::new();
            let named = token_refs.iter().map(|t| (t.clone(), ref_span(t)));
            for (name, span) in
                named.chain(terminals.iter().map(|(_, id)| (id.to_string(), id.span())))
            {
                if !names.iter().any(|(n, _)| *n == name) {
                    names.push((name, span));
                }
            }
            vec![token_queries(path, &names)]
        }
        None => Vec::new(),
    };

    // ---- the bridge tables (C1): declared terminals + their kinds.
    // Payload terminals ride along under strict discipline (their
    // kinds are the same named ABI); the whole mapping is proved
    // closed at RUNTIME construction (parso_core::compat::Bridge)
    // — the macro links names, the runtime proves values.
    let bridge_tables: Vec<TokenStream2> = if strict_bridge {
        // payload terminals in first-use order, then the declared
        // exacts — order is not semantic (the runtime bridge is
        // kind-indexed), only determinism is
        let mut payloads: Vec<&String> = Vec::new();
        for t in token_refs {
            if !payloads.contains(&t) {
                payloads.push(t);
            }
        }
        let term_exprs: Vec<TokenStream2> = payloads
            .iter()
            .map(|p| {
                quote! { #runtime::compat::Term::Payload(#p) }
            })
            .chain(terminals.iter().map(|(c, _)| {
                quote! { #runtime::compat::Term::Exact(#c) }
            }))
            .collect();
        let kind_exprs: Vec<TokenStream2> = payloads
            .iter()
            .map(|p| token_kind(p, ref_span(p)))
            .chain(
                terminals
                    .iter()
                    .map(|(_, id)| token_kind(&id.to_string(), id.span())),
            )
            .collect();
        let n = term_exprs.len();
        let tables = vec![quote! {
            /// The scanner↔parser bridge's terminal table (C1):
            /// parallel with [`TERMINAL_KINDS`] — payload terminals
            /// in first-use order, then the declared exacts. Proved
            /// closed against the lexer's rules at construction
            /// (`parso_core::compat::Bridge`).
            pub const TERMINALS:
                [#runtime::compat::Term<char, &'static str>; #n] =
                [#(#term_exprs),*];

            /// The lexer kinds of [`TERMINALS`]' entries (the
            /// named kind ABI the `lexer!` emitted).
            pub const TERMINAL_KINDS: [u8; #n] = {
                use super::*;
                [#(#kind_exprs),*]
            };
        }];
        if dump {
            eprintln!(
                "grammar {}: {} terminals linked ({} payload, {} \
                 exact) — closure proved at construction by \
                 parso_core::compat",
                parsed.name,
                n,
                payloads.len(),
                terminals.len(),
            );
        }
        tables
    } else {
        Vec::new()
    };

    // A terminal's kind, the lexer's constant of its token: what every
    // tier below names it by.
    let kind_of = |t: &parso_core::lr::ExpectedTerm<char, &str>| {
        let id = match t {
            parso_core::lr::ExpectedTerm::Term(parso_core::lr::Term::Exact(c)) => terminals
                .iter()
                .find(|(x, _)| x == c)
                .expect("strict: every exact terminal is declared")
                .1
                .to_string(),
            parso_core::lr::ExpectedTerm::Term(parso_core::lr::Term::Payload(p)) => p.to_string(),
            parso_core::lr::ExpectedTerm::Eof => unreachable!("the end of input has no kind"),
        };
        token_kind(&id, token_span(&id))
    };

    // ---- the direct-coded tier: the LR(1) tables as code, over the
    // lexer's dense kinds. Needs the strict bridge for those kinds; other
    // grammars stay on `Lr::parse` or the forest.
    // The tables, written out where a `parser!`'s `handle()` asks them
    // of the grammar (see `handle`).
    let mut kept: Option<String> = None;
    let direct_tier = if strict_bridge {
        lr.as_ref().and_then(|lr| {
            if tables {
                kept = Some(parso_dsl::baked::encode(&lr.to_parts()));
            }
            if dump {
                eprintln!("grammar {}: {}", parsed.name, lr.plan().dump());
            }
            let prod_of = |p: &str| {
                prod_vocab
                    .iter()
                    .find(|(_, o)| o == p)
                    .expect("every prod entered the vocabulary")
                    .0
                    .clone()
            };
            lr_arms::direct_lr(
                &lr,
                walked,
                parsed.is_bytes,
                &runtime,
                &|n: &str| node_of(n).clone(),
                &prod_of,
                &kind_of,
            )
        })
    } else {
        None
    };
    // ---- the predictive tier: a recognizer for each rule the grammar
    // asks one for, emitted from the parse plan. A rule one token doesn't
    // decide is refused here with the plan's own conflicts.
    let mut descent_tier = TokenStream2::new();
    let first_descent = skips
        .first()
        .or(chooses.first())
        .map(|i| i.span())
        .or(steps)
        .or(parsed.reader);
    // Whether the lexer's kinds are named in the grammar's module already,
    // for a semantics that descends to read them by the same names.
    let mut kinds_named = false;
    if let Some(first) = first_descent {
        let Some(path) = tokens_path.as_ref().filter(|_| strict_bridge) else {
            return Err(syn::Error::new(
                first,
                "`skip`, `choose`, `steps` and `reader` read the lexer's kinds, so a grammar with any of them \
                 needs `tokens` and a `terminal` declaration for every exact terminal",
            )
            .into());
        };
        descent_tier.extend(descent::kind_consts(&plan, &kind_of));
        kinds_named = true;
        let prod_ident = |p: &str| {
            prod_vocab
                .iter()
                .find(|(_, o)| o == p)
                .expect("every prod entered the vocabulary")
                .0
                .clone()
        };
        // What `describe_expected` says at run time, said here: the
        // grammar's one wording of a terminal, its `label` words where
        // it says them (see `Grammar::said`).
        let describe_term = |t: &parso_core::lr::ExpectedTerm<char, &str>| parsed.model.said(t);
        // `skip x;` and `choose x;` name a rule, once each: `lower`
        // refused what is neither, by the words a handle refuses it.
        let declared = skips.iter().map(|r| ("skip", r)).chain(chooses.iter().map(|r| ("choose", r)));
        for (what, rule) in declared {
            let name = rule.to_string();
            let Some(nt) = plan.nonterminals().iter().position(|n| *n == name.as_str()) else {
                unreachable!("`lower` refused `{what} {name}`: no such rule");
            };
            if !plan.predictive(nt as u32) {
                return Err(syn::Error::new(rule.span(), descent::why_not(&plan, nt as u32)).into());
            }
            descent_tier.extend(if what == "skip" {
                descent::skip_fn(&plan, nt as u32, rule, &runtime)
            } else {
                let label = token_labels
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, t)| t.as_str());
                descent::choose_fn(
                    &plan,
                    nt as u32,
                    rule,
                    &runtime,
                    &prod_ident,
                    &describe_term,
                    label,
                )
            });
        }
        if parsed.reader.is_some() {
            let nt_of = |rule: &Ident| {
                plan.nonterminals().iter().position(|n| *n == rule.to_string().as_str()).expect("checked above") as u32
            };
            let chosen: Vec<reader::Chosen<'_>> = chooses
                .iter()
                .map(|rule| reader::Chosen {
                    rule,
                    takes: reader::begins_with_a_token(&plan, nt_of(rule), &mut Vec::new()),
                })
                .collect();
            let skipped: Vec<reader::Skipped<'_>> = skips
                .iter()
                .map(|rule| {
                    let name = rule.to_string();
                    let words = token_labels
                        .iter()
                        .find(|(n, _)| *n == name)
                        .map_or(name.clone(), |(_, t)| t.clone());
                    reader::Skipped { rule, words }
                })
                .collect();
            descent_tier.extend(reader::reader(
                &plan,
                &runtime,
                path,
                &parsed.name,
                &chosen,
                &skipped,
                &|col| describe_term(&plan.term(col)),
            ));
        }
        if let Some(span) = steps {
            if let Some(nt) = (0..plan.nonterminals().len() as u32).find(|&nt| !plan.predictive(nt))
            {
                return Err(syn::Error::new(
                    span,
                    format!("`steps` needs every rule decided by one token: {}", descent::why_not(&plan, nt)),
                )
                .into());
            }
            let start_ix = plan
                .nonterminals()
                .iter()
                .position(|n| *n == start_nt)
                .expect("the start is a rule") as u32;
            let label_of = |name: &str| {
                token_labels
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, t)| t.clone())
            };
            descent_tier.extend(steps::steps_mod(
                &plan,
                start_ix,
                &runtime,
                &prod_ident,
                &describe_term,
                &label_of,
            ));
        }
    }
    // ---- the typed tree: an enum per rule and a fold from the reduce
    // tape, so it goes where the direct tier goes; and the semantics,
    // a trait the user implements, folded from the same tape.
    let rule_spans: Vec<(String, proc_macro2::Span)> = lowered
        .rules
        .iter()
        .map(|(rule, pos, _)| (rule.clone(), parsed.spans.span(*pos)))
        .collect();
    let action_spans: Vec<(String, proc_macro2::Span)> = lowered
        .sugar
        .iter()
        .filter_map(|sugar| match &sugar.item {
            parso_dsl::grammar::Item::Action(action) => Some((sugar.nt.clone(), parsed.spans.span(action.pos))),
            _ => None,
        })
        .collect();
    let name_spans = ast::NameSpans { rules: &rule_spans, labels: &label_spans, actions: &action_spans, lowered: &lowered };
    let ignored: Vec<Ident> = ignores.iter().map(|id| Ident::new(&format!("K_{}", crate::head::strip_raw(id)), id.span())).collect();
    let ast_tier = match parsed.ast {
        None => TokenStream2::new(),
        Some(span) if direct_tier.is_none() => {
            return Err(syn::Error::new(
                span,
                "`ast` folds the tape of the direct LR tier, which this grammar doesn't have: \
                 it needs `tokens`, a `terminal` declaration for every exact terminal, and \
                 to be LR(1)",
            )
            .into());
        }
        Some(span) => {
            let start_ix = plan
                .nonterminals()
                .iter()
                .position(|n| *n == start_nt)
                .expect("the start is a rule") as u32;
            // One token deciding every production, the tree is built as
            // the kinds are read; the walk reads the lexer's kinds by the
            // names the descent tier gave them, or gives them here.
            let one_pass = plan.is_ll1();
            if one_pass && first_descent.is_none() {
                descent_tier.extend(descent::kind_consts(&plan, &kind_of));
                kinds_named = true;
            }
            let tokens = tokens_path.as_ref().expect("the direct tier has `tokens`");
            // A limit on nesting is counted by the fold, so the tree is
            // built from the tape where one is said.
            let one_pass = one_pass && nesting.is_none();
            match ast::ast_mod(
                &plan, start_ix, &runtime, one_pass, tokens, &name_spans, &ignored, nesting, ast_spans,
            ) {
                Ok(m) => m,
                Err(why) => return Err(syn::Error::new(span, why).into()),
            }
        }
    };
    // `output name, …;`: the methods a session stops after, each where
    // it is written, that a name no method has is refused at its place.
    let output: Vec<(String, Span)> = parsed
        .model
        .output
        .as_ref()
        .map(|(_, names)| names.iter().map(|named| (named.name.clone(), parsed.spans.span(named.pos))).collect())
        .unwrap_or_default();
    let silents: Vec<(String, Span)> = parsed
        .model
        .silents
        .iter()
        .map(|named| (named.name.clone(), parsed.spans.span(named.pos)))
        .collect();
    // ---- the semantics: the direct LR tier's tape, folded into the
    // user's types by the user's methods. No predictive walk, even where
    // one token decides every production: a method runs once per
    // reduction, and never on a speculative pass.
    let semantics_tier = match parsed.semantics {
        None => TokenStream2::new(),
        Some(span) if direct_tier.is_none() => {
            return Err(syn::Error::new(
                span,
                "`semantics` folds the tape of the direct LR tier, which this grammar doesn't have: \
                 it needs `tokens`, a `terminal` declaration for every exact terminal, and \
                 to be LR(1)",
            )
            .into());
        }
        Some(_) => {
            let start_ix = plan
                .nonterminals()
                .iter()
                .position(|n| *n == start_nt)
                .expect("the start is a rule") as u32;
            let tokens = tokens_path.as_ref().expect("the direct tier has `tokens`");
            let (sem_tokens, used_walk) = semantics::semantics_mod(&plan, start_ix, &runtime, tokens, &name_spans, &ignored, nesting, lr.as_ref(), output.as_slice(), silents.as_slice(), parsed.is_bytes)?;
            // Emit dense token kind constants for predictive and hybrid `WalkIr` semantics.
            if used_walk && !kinds_named {
                descent_tier.extend(descent::kind_consts(&plan, &kind_of));
            }
            sem_tokens
        }
    };
    // ---- how each exact terminal is written: its token's one spelling,
    // from the lexer, for whoever writes what this grammar reads.
    let spelling_tier = match tokens_path.as_ref().filter(|_| !terminals.is_empty()) {
        None => TokenStream2::new(),
        Some(path) => {
            let consts = terminals.iter().map(|(c, id)| {
                let s = format_ident!("S_{}", id);
                let doc = format!("How the terminal `{c:?}` is written: the text of token `{id}`.");
                quote! {
                    #[doc = #doc]
                    pub const #id: &lexed::Text = {
                        #[allow(unused_imports)]
                        use super::super::*;
                        #path::#s
                    };
                }
            });
            quote! {
                /// The text of each exact terminal, by its token's name: what
                /// a writer puts out for this grammar to read back. They are
                /// the lexer's own, so a writer that takes its punctuation
                /// from here can't spell one the lexer doesn't read, and a
                /// terminal whose token is not one literal doesn't compile.
                #[allow(non_upper_case_globals)]
                pub mod spelling {
                    #[allow(unused_imports)]
                    mod lexed {
                        use super::super::super::*;
                        pub type Text = #path::Text;
                    }
                    #(#consts)*
                }
            }
        }
    };
    let dsl = dsl_const("grammar", &parso_dsl::print::grammar(&parsed.model));
    let expanded = quote! {
        pub mod #module {
            #dsl

            #spelling_tier

            /// The grammar's node vocabulary — also its nonterminal
            /// vocabulary (every row's node IS its nt). The DSL's
            /// spelling, `$` sanitized; [`fmt::Display`](core::fmt::Display)
            /// renders the original. Match THIS, never a string: a
            /// renamed rule is a compile error here, not a silent
            /// fall-through.
            #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::cmp::PartialOrd, ::core::cmp::Ord, ::core::hash::Hash)]
            #[allow(non_camel_case_types)]
            pub enum Node {
                #(#node_variants),*
            }

            /// The grammar's production vocabulary, shared across
            /// rules (`nil`/`cons` serve every list shape). The DSL's
            /// spelling; Display renders the original.
            #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::cmp::PartialOrd, ::core::cmp::Ord, ::core::hash::Hash)]
            #[allow(non_camel_case_types)]
            pub enum Prod {
                #(#prod_variants),*
            }

            impl ::core::fmt::Display for Node {
                fn fmt(
                    &self,
                    f: &mut ::core::fmt::Formatter<'_>,
                ) -> ::core::fmt::Result {
                    match self {
                        #(#node_display)*
                    }
                }
            }

            impl ::core::fmt::Display for Prod {
                fn fmt(
                    &self,
                    f: &mut ::core::fmt::Formatter<'_>,
                ) -> ::core::fmt::Result {
                    match self {
                        #(#prod_display)*
                    }
                }
            }

            /// The start nonterminal — the one entry point, typed.
            pub const START: Node = Node::#start_variant;

            /// The grammar — construction and validation ran at compile
            /// time; this rebuilds the same checked tables, over the
            /// typed vocabulary (`Node`/`Prod` in the node, nonterminal
            /// and production slots; payload names stay strings — their
            /// lexer seam is the proved bridge's).
            pub fn grammar(
            ) -> #runtime::cfg::Grammar<char, &'static str, Node, Prod, Node> {
                #runtime::cfg::Grammar::from_prods([
                    #((#node_code, #node_code, #prod_code, ::std::vec![#(#sym_code),*]),)*
                ])
                .expect("validated at compile time")
            }

            /// A human name for an expected terminal, from the `label`
            /// declarations.
            pub fn describe_expected(
                t: &#runtime::lr::ExpectedTerm<char, &'static str>,
            ) -> ::std::string::String {
                match t {
                    #(#label_arms)*
                    #(#token_label_arms)*
                    #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Exact(c)) => ::std::format!("'{c}'"),
                    #runtime::lr::ExpectedTerm::Term(#runtime::lr::Term::Payload(p)) => ::std::format!("{p}"),
                    #runtime::lr::ExpectedTerm::Eof => ::std::string::String::from("end of input"),
                }
            }

            /// The words a rule is said in where an error names it, from
            /// its `label`; `None` where it has none and is said by name.
            #[doc(hidden)]
            #[allow(dead_code)]
            pub fn describe_rule(rule: &str) -> ::core::option::Option<&'static str> {
                match rule {
                    #(#rule_label_arms)*
                    _ => ::core::option::Option::None,
                }
            }

            #(#token_markers)*

            #(#bridge_tables)*


            #direct_tier
            #descent_tier
            #ast_tier
            #semantics_tier
        }
    };
    Ok(GrammarOut { module: expanded, tables: kept })
}

/// The typed vocabulary's variant: the DSL spelling verbatim, `$`
/// (illegal in identifiers) becomes `_`, keywords ride `r#` (json's
/// `"true"`/`"false"` prods) — Display still renders the original.
/// `None` for a name no variant can have, which the DSL's lowering
/// refuses at its label before this is reached.
fn variant_of(name: &str) -> Option<proc_macro2::Ident> {
    // A rule's only production, which has no label.
    if name.is_empty() {
        return Some(proc_macro2::Ident::new("__only", Span::call_site()));
    }
    let sanitized = name.replace('$', "_");
    syn::parse_str::<proc_macro2::Ident>(&sanitized).or_else(|_| syn::parse_str(&format!("r#{sanitized}"))).ok()
}
