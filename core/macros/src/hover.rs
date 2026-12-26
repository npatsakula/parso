//! Span-mapped hover documentation and intra-DSL symbol anchors for
//! `lexer!`, `grammar!`, and `parser!`.
//!
//! Emits a hidden `const _: () = { ... };` block containing:
//! - Unit-struct references to `#runtime::dsl_docs::<kw>` carrying each DSL
//!   keyword's original `Span`, giving rust-analyzer hover docs and distinct
//!   semantic highlighting for keywords.
//! - Hidden local structs for declared modes, `let` bindings, tokens, and
//!   rules (with one-line doc previews), referenced at every use site for
//!   intra-DSL hover, go-to-definition, find-references, and rename.

use std::collections::BTreeMap;

use proc_macro2::{Delimiter, Ident, Span, TokenStream as TokenStream2, TokenTree};
use quote::quote;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Lexer,
    Bytes,
    Grammar,
    Parser,
}

/// Every keyword struct exported by `parso_core::dsl_docs`.
fn is_doc_keyword(word: &str) -> bool {
    matches!(
        word,
        "ws" | "keywords"
            | "comment"
            | "mode"
            | "push"
            | "pop"
            | "goto"
            | "any"
            | "bytes"
            | "items"
            | "extent"
            | "end"
            | "top"
            | "tag"
            | "last"
            | "varint"
            | "u8"
            | "u16"
            | "u24"
            | "u32"
            | "u40"
            | "u48"
            | "u56"
            | "u64"
            | "u16le"
            | "u24le"
            | "u32le"
            | "u40le"
            | "u48le"
            | "u56le"
            | "u64le"
            | "tokens"
            | "start"
            | "rule"
            | "label"
            | "terminal"
            | "ignore"
            | "left"
            | "right"
            | "none"
            | "sep"
            | "sep1"
            | "ast"
            | "spans"
            | "no_ast"
            | "semantics"
            | "output"
            | "silent"
            | "skip"
            | "choose"
            | "steps"
            | "reader"
            | "tables"
            | "nesting"
            | "unlimited"
            | "lang"
            | "file"
    )
}

fn is_grammar_directive(word: &str) -> bool {
    matches!(
        word,
        "tokens"
            | "start"
            | "rule"
            | "label"
            | "terminal"
            | "ignore"
            | "skip"
            | "choose"
            | "silent"
            | "ast"
            | "no_ast"
            | "semantics"
            | "output"
            | "steps"
            | "reader"
            | "tables"
            | "nesting"
            | "lang"
    )
}

fn is_count_keyword(word: &str) -> bool {
    matches!(
        word,
        "tag"
            | "last"
            | "varint"
            | "u8"
            | "u16"
            | "u24"
            | "u32"
            | "u40"
            | "u48"
            | "u56"
            | "u64"
            | "u16le"
            | "u24le"
            | "u32le"
            | "u40le"
            | "u48le"
            | "u56le"
            | "u64le"
    )
}

fn safe_ident(name: &str, span: Span) -> Option<Ident> {
    let raw = name.strip_prefix("r#").unwrap_or(name);
    if raw.is_empty() || matches!(raw, "self" | "Self" | "super" | "crate" | "_") {
        return None;
    }
    if syn::parse_str::<Ident>(raw).is_ok() {
        Some(Ident::new(raw, span))
    } else if syn::parse_str::<Ident>(&format!("r#{raw}")).is_ok() {
        Some(Ident::new_raw(raw, span))
    } else {
        None
    }
}

fn ident_name(id: &Ident) -> String {
    let s = id.to_string();
    s.strip_prefix("r#").unwrap_or(&s).to_string()
}

fn preview(tokens: &[TokenTree]) -> String {
    let ts: TokenStream2 = tokens.iter().cloned().collect();
    let flat = ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut count = 0usize;
    for ch in flat.chars() {
        if count >= 117 {
            out.push_str("...");
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn format_doc(header: &str, body: &str) -> String {
    if body.is_empty() {
        header.to_string()
    } else {
        let escaped = body.replace('`', "'");
        format!("{header}\n\n```text\n{escaped}\n```")
    }
}

fn is_punct(t: Option<&TokenTree>, ch: char) -> bool {
    matches!(t, Some(TokenTree::Punct(p)) if p.as_char() == ch)
}

fn is_ident(t: Option<&TokenTree>, word: &str) -> bool {
    matches!(t, Some(TokenTree::Ident(id)) if id == word)
}

fn is_arrow(tokens: &[TokenTree], i: usize) -> bool {
    matches!(
        (tokens.get(i), tokens.get(i + 1)),
        (Some(TokenTree::Punct(eq)), Some(TokenTree::Punct(gt)))
            if eq.as_char() == '=' && eq.spacing() == proc_macro2::Spacing::Joint && gt.as_char() == '>'
    )
}

fn is_rule_head(stmt: &[TokenTree]) -> bool {
    let mut k = 0;
    while let Some(TokenTree::Ident(id)) = stmt.get(k) {
        let w = ident_name(id);
        if matches!(w.as_str(), "silent" | "choose" | "skip") {
            k += 1;
        } else {
            return w == "rule";
        }
    }
    false
}

/// Splits a braced body into statements terminated by `;`, or by `{ ... }`
/// for `mode name { ... }` and `[silent|choose|skip]* rule name ["label"] { ... }`.
fn split_statements(tokens: &[TokenTree]) -> Vec<&[TokenTree]> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        let cur = &tokens[start..];
        let is_mode = is_ident(cur.first(), "mode") && i - start == 2;
        let is_rule = is_rule_head(cur);
        let ends = match &tokens[i] {
            TokenTree::Punct(p) if p.as_char() == ';' => true,
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => is_mode || is_rule,
            _ => false,
        };
        if ends {
            out.push(&tokens[start..=i]);
            start = i + 1;
        }
        i += 1;
    }
    if start < tokens.len() {
        out.push(&tokens[start..]);
    }
    out
}

#[derive(Default)]
struct Collector {
    modes: BTreeMap<String, (Ident, String)>,
    lets: BTreeMap<String, (Ident, String)>,
    tokens: BTreeMap<String, (Ident, String)>,
    rules: BTreeMap<String, (Ident, String)>,
    keywords: Vec<Ident>,
    mode_refs: Vec<Ident>,
    let_refs: Vec<Ident>,
    token_refs: Vec<Ident>,
    rule_refs: Vec<Ident>,
}

impl Collector {
    fn kw(&mut self, id: &Ident) {
        let name = ident_name(id);
        if is_doc_keyword(&name) {
            self.keywords.push(Ident::new(&name, id.span()));
        }
    }

    fn declare_mode(&mut self, id: &Ident) {
        let name = ident_name(id);
        if let Some(safe) = safe_ident(&name, id.span()) {
            self.modes
                .entry(name.clone())
                .or_insert_with(|| (safe, format!("Lexer mode `{name}`.")));
        }
    }

    fn declare_let(&mut self, id: &Ident, rhs: &[TokenTree]) {
        let name = ident_name(id);
        if let Some(safe) = safe_ident(&name, id.span()) {
            let doc = format_doc(&format!("Named pattern `let {name}`."), &preview(rhs));
            self.lets.entry(name).or_insert((safe, doc));
        }
    }

    fn declare_token(&mut self, id: &Ident, label: Option<&str>, rhs: &[TokenTree]) {
        let name = ident_name(id);
        if name == "ws" {
            return;
        }
        if let Some(safe) = safe_ident(&name, id.span()) {
            let header = match label {
                Some(l) => format!("Token `{name}` ({l})."),
                None => format!("Token `{name}`."),
            };
            let doc = format_doc(&header, &preview(rhs));
            self.tokens.entry(name).or_insert((safe, doc));
        }
    }

    fn declare_rule(&mut self, id: &Ident, label: Option<&str>, body: &[TokenTree]) {
        let name = ident_name(id);
        if let Some(safe) = safe_ident(&name, id.span()) {
            let header = match label {
                Some(l) => format!("Grammar rule `{name}` ({l})."),
                None => format!("Grammar rule `{name}`."),
            };
            let doc = format_doc(&header, &preview(body));
            self.rules.entry(name).or_insert((safe, doc));
        }
    }

    fn mode_ref(&mut self, id: &Ident) {
        let name = ident_name(id);
        if self.modes.contains_key(&name)
            && let Some(safe) = safe_ident(&name, id.span())
        {
            self.mode_refs.push(safe);
        }
    }

    fn let_ref(&mut self, id: &Ident) {
        let name = ident_name(id);
        if self.lets.contains_key(&name)
            && let Some(safe) = safe_ident(&name, id.span())
        {
            self.let_refs.push(safe);
        }
    }

    fn token_ref(&mut self, id: &Ident) {
        let name = ident_name(id);
        if self.tokens.contains_key(&name)
            && let Some(safe) = safe_ident(&name, id.span())
        {
            self.token_refs.push(safe);
        }
    }

    fn rule_ref(&mut self, id: &Ident) {
        let name = ident_name(id);
        if self.rules.contains_key(&name)
            && let Some(safe) = safe_ident(&name, id.span())
        {
            self.rule_refs.push(safe);
        }
    }
}

fn lit_str_value(t: &TokenTree) -> Option<String> {
    syn::parse2::<syn::LitStr>(t.clone().into()).ok().map(|s| s.value())
}

fn strip_trailing_semi(tokens: &[TokenTree]) -> &[TokenTree] {
    match tokens.last() {
        Some(TokenTree::Punct(p)) if p.as_char() == ';' => &tokens[..tokens.len() - 1],
        _ => tokens,
    }
}

/// Pass 1: collect all declared modes, `let` bindings, tokens, and rules.
fn collect_decls(stmt: &[TokenTree], kind: Kind, in_mode: bool, col: &mut Collector) {
    let Some(TokenTree::Ident(first)) = stmt.first() else { return };
    let head = ident_name(first);

    // `mode <name> { ... }`
    if head == "mode" && !in_mode && matches!(kind, Kind::Lexer | Kind::Parser) {
        if let Some(TokenTree::Ident(mode_name)) = stmt.get(1) {
            col.declare_mode(mode_name);
        }
        if let Some(TokenTree::Group(g)) = stmt.get(2)
            && g.delimiter() == Delimiter::Brace
        {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            for s in split_statements(&inner) {
                collect_decls(s, kind, true, col);
            }
        }
        return;
    }

    // `[silent|choose|skip]* rule <name> ["label"] { ... }`
    if matches!(kind, Kind::Grammar | Kind::Parser | Kind::Bytes) && is_rule_head(stmt) {
        let mut k = 0;
        while let Some(TokenTree::Ident(id)) = stmt.get(k) {
            if matches!(ident_name(id).as_str(), "silent" | "choose" | "skip") {
                k += 1;
            } else {
                break;
            }
        }
        if let Some(TokenTree::Ident(rule_name)) = stmt.get(k + 1) {
            let (label, brace_at) = match stmt.get(k + 2) {
                Some(t @ TokenTree::Literal(_)) => (lit_str_value(t), k + 3),
                _ => (None, k + 2),
            };
            let body: Vec<TokenTree> = match stmt.get(brace_at) {
                Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace => g.stream().into_iter().collect(),
                _ => Vec::new(),
            };
            col.declare_rule(rule_name, label.as_deref(), &body);
        }
        return;
    }

    if matches!(kind, Kind::Grammar) {
        return;
    }

    // `let <name> = <rhs>;`
    if head == "let" {
        if let Some(TokenTree::Ident(let_name)) = stmt.get(1)
            && is_punct(stmt.get(2), '=')
        {
            col.declare_let(let_name, strip_trailing_semi(&stmt[3..]));
        }
        return;
    }

    // `end <Name> [= ...];`
    if head == "end" && matches!(kind, Kind::Bytes | Kind::Parser) {
        if let Some(TokenTree::Ident(end_name)) = stmt.get(1) {
            let rhs = if is_punct(stmt.get(2), '=') {
                strip_trailing_semi(&stmt[3..])
            } else {
                &[]
            };
            col.declare_token(end_name, Some("synthetic container end"), rhs);
        }
        return;
    }

    // `[ignore|top] <Name> ["label"] = <rhs>;`
    let (tok_at, is_inline_mod) = if matches!(head.as_str(), "ignore" | "top")
        && stmt.iter().any(|t| is_punct(Some(t), '='))
    {
        (1, true)
    } else {
        (0, false)
    };
    if !is_inline_mod && (is_grammar_directive(&head) || matches!(head.as_str(), "ws" | "keywords" | "comment" | "use")) {
        return;
    }
    if let Some(TokenTree::Ident(tok_name)) = stmt.get(tok_at) {
        let (label, eq_at) = match stmt.get(tok_at + 1) {
            Some(t @ TokenTree::Literal(_)) => (lit_str_value(t), tok_at + 2),
            _ => (None, tok_at + 1),
        };
        if is_punct(stmt.get(eq_at), '=') {
            col.declare_token(tok_name, label.as_deref(), strip_trailing_semi(&stmt[eq_at + 1..]));
        }
    }
}

/// Scans a lexer RHS expression for keywords (`any`, `push`/`goto`/`pop`, byte
/// count keywords) and `let` / mode references.
fn scan_lexer_rhs(tokens: &[TokenTree], is_bytes: bool, col: &mut Collector) {
    let mut i = 0usize;
    while i < tokens.len() {
        if is_arrow(tokens, i) {
            if let Some(TokenTree::Ident(action)) = tokens.get(i + 2) {
                let name = ident_name(action);
                if matches!(name.as_str(), "push" | "goto" | "pop") {
                    col.kw(action);
                    if matches!(name.as_str(), "push" | "goto")
                        && let Some(TokenTree::Ident(target)) = tokens.get(i + 3)
                    {
                        col.mode_ref(target);
                        i += 4;
                        continue;
                    }
                    i += 3;
                    continue;
                }
            }
            i += 2;
            continue;
        }
        match &tokens[i] {
            TokenTree::Ident(id) => {
                let name = ident_name(id);
                if name == "any" {
                    col.kw(id);
                } else if is_bytes
                    && matches!(name.as_str(), "bytes" | "items" | "extent")
                    && matches!(tokens.get(i + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
                {
                    col.kw(id);
                    if let Some(TokenTree::Group(g)) = tokens.get(i + 1) {
                        let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                        scan_count_expr(&inner, col);
                        i += 2;
                        continue;
                    }
                } else {
                    col.let_ref(id);
                }
            }
            TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                scan_lexer_rhs(&inner, is_bytes, col);
            }
            _ => {}
        }
        i += 1;
    }
}

fn scan_count_expr(tokens: &[TokenTree], col: &mut Collector) {
    for t in tokens {
        match t {
            TokenTree::Ident(id) if is_count_keyword(&ident_name(id)) => col.kw(id),
            TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                scan_count_expr(&inner, col);
            }
            _ => {}
        }
    }
}

/// Scans a rule body (or tier/group body) for `left`/`right`/`none`/`sep`/`sep1`
/// keywords and mode/token/rule references.
fn scan_rule_body(tokens: &[TokenTree], in_alts: bool, col: &mut Collector) {
    let mut i = 0usize;
    while i < tokens.len() {
        // Tier header at the top level of a `rule`: `left [name] { ... }`.
        if !in_alts
            && let TokenTree::Ident(id) = &tokens[i]
            && matches!(ident_name(id).as_str(), "left" | "right" | "none")
        {
            let brace_at = match tokens.get(i + 1) {
                Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace => Some(i + 1),
                Some(TokenTree::Ident(_)) => match tokens.get(i + 2) {
                    Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace => Some(i + 2),
                    _ => None,
                },
                _ => None,
            };
            if let Some(at) = brace_at {
                col.kw(id);
                if let Some(TokenTree::Group(g)) = tokens.get(at) {
                    let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                    scan_rule_body(&inner, true, col);
                }
                i = at + 1;
                continue;
            }
        }

        // Skip `@action` names.
        if is_punct(Some(&tokens[i]), '@') {
            i += 2;
            continue;
        }

        // Skip `= "label"` production labels.
        if is_punct(Some(&tokens[i]), '=') {
            i += 1;
            if matches!(tokens.get(i), Some(TokenTree::Literal(_))) {
                i += 1;
            }
            continue;
        }

        match &tokens[i] {
            TokenTree::Ident(id) => {
                let name = ident_name(id);
                // `sep(x, ',')` / `sep1(x, ',')`
                if matches!(name.as_str(), "sep" | "sep1")
                    && matches!(tokens.get(i + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
                {
                    col.kw(id);
                    if let Some(TokenTree::Group(g)) = tokens.get(i + 1) {
                        let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                        scan_rule_body(&inner, true, col);
                    }
                    i += 2;
                    continue;
                }
                // `mode:Token` or `field:item`
                if is_punct(tokens.get(i + 1), ':') && !is_punct(tokens.get(i + 2), ':') {
                    if let Some(TokenTree::Ident(rhs)) = tokens.get(i + 2) {
                        if col.modes.contains_key(&name) {
                            col.mode_ref(id);
                            col.token_ref(rhs);
                            i += 3;
                            continue;
                        }
                        // Field label: skip `name:` and let the next iteration inspect `rhs`.
                        i += 2;
                        continue;
                    }
                }
                if col.rules.contains_key(&name) {
                    col.rule_ref(id);
                } else if col.tokens.contains_key(&name) {
                    col.token_ref(id);
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                scan_rule_body(&inner, true, col);
            }
            _ => {}
        }
        i += 1;
    }
}

/// Pass 2: collect keyword anchors and symbol references for one statement.
fn collect_refs(stmt: &[TokenTree], kind: Kind, is_bytes: bool, in_mode: bool, col: &mut Collector) {
    let Some(TokenTree::Ident(first)) = stmt.first() else { return };
    let head = ident_name(first);

    // `mode <name> { ... }`
    if head == "mode" && !in_mode && matches!(kind, Kind::Lexer | Kind::Parser) {
        col.kw(first);
        if let Some(TokenTree::Group(g)) = stmt.get(2)
            && g.delimiter() == Delimiter::Brace
        {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            for s in split_statements(&inner) {
                collect_refs(s, kind, is_bytes, true, col);
            }
        }
        return;
    }

    // `[silent|choose|skip]* rule <name> ["label"] { ... }`
    if matches!(kind, Kind::Grammar | Kind::Parser | Kind::Bytes) && is_rule_head(stmt) {
        let mut k = 0;
        while let Some(TokenTree::Ident(id)) = stmt.get(k) {
            let w = ident_name(id);
            if matches!(w.as_str(), "silent" | "choose" | "skip") {
                col.kw(id);
                k += 1;
            } else {
                col.kw(id);
                break;
            }
        }
        let brace_at = match stmt.get(k + 2) {
            Some(TokenTree::Literal(_)) => k + 3,
            _ => k + 2,
        };
        if let Some(TokenTree::Group(g)) = stmt.get(brace_at)
            && g.delimiter() == Delimiter::Brace
        {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            scan_rule_body(&inner, false, col);
        }
        return;
    }

    // Grammar directives.
    let is_inline_ignore = head == "ignore" && stmt.iter().any(|t| is_punct(Some(t), '='));
    if !is_inline_ignore && is_grammar_directive(&head) {
        col.kw(first);
        match head.as_str() {
            "start" => {
                if let Some(TokenTree::Ident(r)) = stmt.get(1) {
                    col.rule_ref(r);
                }
            }
            "skip" | "choose" | "silent" => {
                for t in &stmt[1..] {
                    if let TokenTree::Ident(r) = t {
                        col.rule_ref(r);
                    }
                }
            }
            "ignore" => {
                for t in &stmt[1..] {
                    if let TokenTree::Ident(tok) = t {
                        col.token_ref(tok);
                    }
                }
            }
            "label" => {
                if let Some(TokenTree::Ident(tok)) = stmt.get(1)
                    && is_punct(stmt.get(2), '=')
                {
                    col.token_ref(tok);
                }
            }
            "terminal" => {
                if is_punct(stmt.get(2), '=')
                    && let Some(TokenTree::Ident(tok)) = stmt.get(3)
                {
                    col.token_ref(tok);
                }
            }
            "ast" => {
                if let Some(TokenTree::Ident(w)) = stmt.get(1)
                    && w == "spans"
                {
                    col.kw(w);
                }
            }
            "nesting" => {
                if let Some(TokenTree::Ident(w)) = stmt.get(1)
                    && w == "unlimited"
                {
                    col.kw(w);
                }
            }
            _ => {}
        }
        return;
    }

    if matches!(kind, Kind::Grammar) {
        return;
    }

    // Lexer statements.
    match head.as_str() {
        "ws" => {
            col.kw(first);
            if is_punct(stmt.get(1), '=') {
                scan_lexer_rhs(strip_trailing_semi(&stmt[2..]), is_bytes, col);
            }
        }
        "keywords" | "comment" => {
            col.kw(first);
        }
        "let" => {
            if is_punct(stmt.get(2), '=') {
                scan_lexer_rhs(strip_trailing_semi(&stmt[3..]), is_bytes, col);
            }
        }
        "end" if is_bytes => {
            col.kw(first);
            if is_punct(stmt.get(2), '=') {
                scan_lexer_rhs(strip_trailing_semi(&stmt[3..]), is_bytes, col);
            }
        }
        _ => {
            let tok_at = if matches!(head.as_str(), "ignore" | "top") && stmt.iter().any(|t| is_punct(Some(t), '=')) {
                col.kw(first);
                1
            } else {
                0
            };
            let eq_at = if matches!(stmt.get(tok_at + 1), Some(TokenTree::Literal(_))) {
                tok_at + 2
            } else {
                tok_at + 1
            };
            if is_punct(stmt.get(eq_at), '=') {
                scan_lexer_rhs(strip_trailing_semi(&stmt[eq_at + 1..]), is_bytes, col);
            }
        }
    }
}

/// Emits a `dsl_docs::file` anchor for `[vis] file = "path"` invocations.
pub(crate) fn file_keyword(span: Span, runtime: &TokenStream2) -> TokenStream2 {
    let kw = Ident::new("file", span);
    quote! {
        #[doc(hidden)]
        #[allow(dead_code, unused_variables, non_camel_case_types, non_snake_case, non_upper_case_globals, path_statements)]
        const _: () = {
            let _ = #runtime::dsl_docs::#kw;
        };
    }
}

/// Emits span-mapped hover documentation and intra-DSL symbol anchors for a
/// `lexer!`, `grammar!`, or `parser!` invocation.
pub(crate) fn emit(input: &TokenStream2, kind: Kind, runtime: &TokenStream2) -> TokenStream2 {
    let tokens: Vec<TokenTree> = input.clone().into_iter().collect();
    // Skip leading `#[...]` attributes.
    let mut i = 0usize;
    while is_punct(tokens.get(i), '#')
        && matches!(tokens.get(i + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Bracket)
    {
        i += 2;
    }
    // Skip optional visibility (`pub` / `pub(...)`).
    if is_ident(tokens.get(i), "pub") {
        i += 1;
        if matches!(tokens.get(i), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) {
            i += 1;
        }
    }
    let mut col = Collector::default();
    let mut is_bytes = kind == Kind::Bytes;
    if matches!(kind, Kind::Lexer | Kind::Bytes | Kind::Parser)
        && let Some(TokenTree::Ident(b)) = tokens.get(i)
        && b == "bytes"
        && matches!(tokens.get(i + 1), Some(TokenTree::Ident(_)))
        && matches!(tokens.get(i + 2), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace)
    {
        col.kw(b);
        is_bytes = true;
        i += 1;
    }
    let Some(TokenTree::Group(body)) = tokens.get(i + 1) else { return TokenStream2::new() };
    if body.delimiter() != Delimiter::Brace {
        return TokenStream2::new();
    }
    let body_tokens: Vec<TokenTree> = body.stream().into_iter().collect();
    let stmts = split_statements(&body_tokens);
    for stmt in &stmts {
        collect_decls(stmt, kind, false, &mut col);
    }
    for stmt in &stmts {
        collect_refs(stmt, kind, is_bytes, false, &mut col);
    }

    if col.keywords.is_empty()
        && col.modes.is_empty()
        && col.lets.is_empty()
        && col.tokens.is_empty()
        && col.rules.is_empty()
    {
        return TokenStream2::new();
    }

    let make_mod = |mod_name: &str, entries: &BTreeMap<String, (Ident, String)>| {
        if entries.is_empty() {
            return TokenStream2::new();
        }
        let m = Ident::new(mod_name, Span::call_site());
        let defs = entries.values().map(|(id, doc)| {
            quote! {
                #[doc = #doc]
                pub struct #id;
            }
        });
        quote! {
            mod #m { #(#defs)* }
        }
    };

    let modes_mod = make_mod("__parso_modes", &col.modes);
    let lets_mod = make_mod("__parso_lets", &col.lets);
    let tokens_mod = make_mod("__parso_tokens", &col.tokens);
    let rules_mod = make_mod("__parso_rules", &col.rules);

    let kws = col.keywords;
    let mrefs = col.mode_refs;
    let lrefs = col.let_refs;
    let trefs = col.token_refs;
    let rrefs = col.rule_refs;

    quote! {
        #[doc(hidden)]
        #[allow(dead_code, unused_variables, non_camel_case_types, non_snake_case, non_upper_case_globals, path_statements)]
        const _: () = {
            #modes_mod
            #lets_mod
            #tokens_mod
            #rules_mod
            #( let _ = #runtime::dsl_docs::#kws; )*
            #( let _ = __parso_modes::#mrefs; )*
            #( let _ = __parso_lets::#lrefs; )*
            #( let _ = __parso_tokens::#trefs; )*
            #( let _ = __parso_rules::#rrefs; )*
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(ts: TokenStream2) -> String {
        ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn emits_keyword_and_symbol_anchors_for_parser() {
        let out = flat(emit(
            &quote! {
                pub calc {
                    ws = [' '];
                    let digit = ['0'..='9'];
                    Num = digit+;
                    Open = '{' => push block;
                    mode block {
                        End = '}' => pop;
                    }
                    start expr;
                    ignore Num;
                    rule expr {
                        left { expr "+" expr = "add" }
                        Num = "num",
                        Open block:End = "blk",
                        sep(expr, ",") = "list",
                    }
                }
            },
            Kind::Parser,
            &quote! { ::parso::__private },
        ));
        for kw in ["ws", "mode", "push", "pop", "start", "ignore", "rule", "left", "sep"] {
            assert!(out.contains(&format!("dsl_docs :: {kw} ;")), "missing keyword {kw} in {out}");
        }
        assert!(out.contains("mod __parso_modes"), "{out}");
        assert!(out.contains("let _ = __parso_modes :: block ;"), "{out}");
        assert!(out.contains("mod __parso_lets"), "{out}");
        assert!(out.contains("let _ = __parso_lets :: digit ;"), "{out}");
        assert!(out.contains("mod __parso_tokens"), "{out}");
        assert!(out.contains("let _ = __parso_tokens :: Num ;"), "{out}");
        assert!(out.contains("let _ = __parso_tokens :: End ;"), "{out}");
        assert!(out.contains("mod __parso_rules"), "{out}");
        assert!(out.contains("let _ = __parso_rules :: expr ;"), "{out}");
    }

    #[test]
    fn emits_byte_lexer_keywords_and_skips_unresolved_refs() {
        let out = flat(emit(
            &quote! {
                pub bytes Frames {
                    List = [0x90..=0x9F] items(tag & 0x0F) | MissingLet;
                    Doc = extent(u32le - 4);
                    Raw = 0x01 any bytes(varint);
                    end End;
                }
            },
            Kind::Bytes,
            &quote! { ::parso::__private },
        ));
        for kw in ["bytes", "items", "tag", "extent", "u32le", "any", "varint", "end"] {
            assert!(out.contains(&format!("dsl_docs :: {kw} ;")), "missing keyword {kw} in {out}");
        }
        assert!(!out.contains("__parso_lets :: MissingLet"), "unresolved ref must not be emitted: {out}");
    }

    #[test]
    fn handles_rust_keywords_and_self_safely() {
        let out = flat(emit(
            &quote! {
                lang {
                    ws = [' '];
                    match = "match";
                    self = "self";
                    start type;
                    rule type {
                        match = "m",
                    }
                }
            },
            Kind::Parser,
            &quote! { ::parso::__private },
        ));
        assert!(out.contains("r#match"), "{out}");
        assert!(out.contains("r#type"), "{out}");
        assert!(!out.contains("struct self"), "{out}");
    }

    #[test]
    fn broken_input_still_emits_anchors_without_panic() {
        let out = flat(emit(
            &quote! {
                pub broken {
                    ws = [' '];
                    A = | ;
                    start r;
                    rule r { A = "a", }
                }
            },
            Kind::Parser,
            &quote! { ::parso::__private },
        ));
        assert!(out.contains("dsl_docs :: ws ;"), "{out}");
        assert!(out.contains("dsl_docs :: start ;"), "{out}");
    }
}
