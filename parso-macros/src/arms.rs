//! The arm emitters: the shared walk algorithms behind the structural
//! and group emission routes. Every route that walks the same shape —
//! a flat DFA body, a needle-delimited body, an escape ladder, an
//! exclusion walk-back — emits through exactly one function here,
//! parameterized by its success and error actions; the callers in
//! `lib.rs` stay thin loops over the planner's output.
//!
//! Everything in this module is compile-time emission: a function
//! returns the tokens for one arm of the emitted scanner, byte-spans
//! and kinds pushed exactly as the runtime tables would.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::Ident;

/// What a completed token does — the ONE seam between the batch and
/// pull emissions. `Batch` pushes into `out` and continues `'outer`
/// (the group tail in `lib.rs`); `Pull` is the same trial code with
/// the kind *index* in `best`, for the one-token `__parso_scan_at`
/// (its tail returns instead of pushing). The trials themselves are
/// tail-independent: maximal munch lives in the `best`/`best_len`
/// locals either way.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tail {
    Batch,
    Pull,
}

impl Tail {
    /// The value a winning trial stores in `best`: the kind index
    /// either way — the batch loop pushes it into `kinds` beside the
    /// span, the pull core returns it (`kind_of` maps at the
    /// consumer).
    fn best_value(&self, kind: usize) -> TokenStream2 {
        quote! { #kind }
    }
}

// ---------------------------------------------------------------------
// Pattern helpers.

fn byte_ranges(mut bs: Vec<u8>) -> Vec<(u8, u8)> {
    bs.sort_unstable();
    bs.dedup();
    let mut out = Vec::new();
    let mut k = 0;
    while k < bs.len() {
        let lo = bs[k];
        let mut hi = lo;
        while k + 1 < bs.len() && bs[k + 1] == hi + 1 {
            k += 1;
            hi = bs[k];
        }
        out.push((lo, hi));
        k += 1;
    }
    out
}

/// `matches!(#x, 48u8..=57u8 | 65u8)` from a char class.
fn class_matches(chars: &[char], x: TokenStream2) -> TokenStream2 {
    let bs: Vec<u8> =
        chars.iter().map(|c| *c as u32 as u8).collect();
    let pats: Vec<TokenStream2> = byte_ranges(bs)
        .into_iter()
        .map(|(lo, hi)| {
            if lo == hi {
                quote! { #lo }
            } else {
                quote! { #lo..=#hi }
            }
        })
        .collect();
    quote! { matches!(#x, #(#pats)|*) }
}

/// `matches!(#x, …)` from raw needle bytes.
fn byte_matches(bytes: &[u8], x: TokenStream2) -> TokenStream2 {
    let pats: Vec<TokenStream2> = byte_ranges(bytes.to_vec())
        .into_iter()
        .map(|(lo, hi)| {
            if lo == hi {
                quote! { #lo }
            } else {
                quote! { #lo..=#hi }
            }
        })
        .collect();
    quote! { matches!(#x, #(#pats)|*) }
}

/// A `ByteSet` const-expression from raw bytes, grouped into ranges —
/// the baked form of every expected set the structural arms report.
pub(super) fn byte_set_expr(
    runtime: &TokenStream2,
    bytes: Vec<u8>,
) -> TokenStream2 {
    let ranges = byte_ranges(bytes);
    let mut expr = quote! { #runtime::lex::ByteSet::empty() };
    for (lo, hi) in ranges {
        expr = quote! { #expr.union(#runtime::lex::ByteSet::range(#lo, #hi)) };
    }
    expr
}

/// The bytes that continue a delimited body: every ASCII byte plus the
/// UTF-8 lead bytes (both exit bytes — close quote, escape mark —
/// transition productively too, so nothing is subtracted).
fn body_continue_expr(runtime: &TokenStream2) -> TokenStream2 {
    let mut bs: Vec<u8> = (0..=0x7f).collect();
    bs.extend(0xc2..=0xf4);
    byte_set_expr(runtime, bs)
}

/// `bytes[at..].starts_with(lit)` as an inline compare chain —
/// `starts_with` becomes a libc call, which measured 5% of the scan.
fn inline_starts(
    bytes: TokenStream2,
    at: TokenStream2,
    lit: &[char],
) -> TokenStream2 {
    let n = lit.len();
    let mut cond = quote! { #bytes.len() - #at >= #n };
    for (k, &c) in lit.iter().enumerate() {
        let b = c as u32 as u8;
        let idx = if k == 0 {
            at.clone()
        } else {
            let kk = k;
            quote! { #at + #kk }
        };
        cond = quote! { #cond && #bytes[#idx] == #b };
    }
    cond
}

fn lit_bytes(chars: &[char]) -> syn::LitByteStr {
    let v: Vec<u8> = chars.iter().map(|c| *c as u32 as u8).collect();
    syn::LitByteStr::new(&v, proc_macro2::Span::call_site())
}

/// The match-arm pattern for a token's first bytes.
fn arm_pattern(dispatch: &[u8; 256], k: usize) -> TokenStream2 {
    let bs: Vec<u8> = (0..256u32)
        .filter(|&b| dispatch[b as usize] == (k + 1) as u8)
        .map(|b| b as u8)
        .collect();
    let pats: Vec<TokenStream2> = byte_ranges(bs)
        .into_iter()
        .map(|(lo, hi)| {
            if lo == hi {
                quote! { #lo }
            } else {
                quote! { #lo..=#hi }
            }
        })
        .collect();
    quote! { #(#pats)|* }
}

/// One `structural` match arm: push the extent and advance, or fail
/// with the token-start offset.

/// Bakes a delimited token's exact body automaton: const declarations
/// (byte-transition table with dead = 0, accepting flags) plus the
/// idents referencing them; the start state is a plain literal.
fn dfa_consts(
    d: &parso_core::shape::Delimited,
    tag: &str,
    runtime: &TokenStream2,
    with_expected: bool,
) -> (TokenStream2, TokenStream2, TokenStream2, u32) {
    use parso_core::shape::BodyScan;
    let BodyScan::Dfa(dfa) = &d.body else {
        unreachable!("family branches are gated to DFA bodies")
    };
    // The DFA is char-classed; byte-safety was checked at the gate,
    // so per-byte class lookup is exact.
    let probe = char::REPLACEMENT_CHARACTER;
    let n = dfa.state_count();
    let mut table = vec![0u32; n * 256];
    for st in 0..n {
        for b in 0..256u32 {
            let ch = char::from_u32(b).unwrap_or(probe);
            table[st * 256 + b as usize] = dfa.step_sym(st as u32, &ch);
        }
    }
    let acc: Vec<bool> = (0..n).map(|st| dfa.is_accepting(st as u32)).collect();
    let tname = format_ident!("__PARSO_FAM_T_{tag}");
    let aname = format_ident!("__PARSO_FAM_A_{tag}");
    // Per-state expected set, baked only where a failure site reads
    // it (the standalone arm): bytes whose transition is live and can
    // still reach acceptance — the same productive-row computation
    // `stuck_error` performs on the merged tables, so a failed walk
    // errors identically to the lex path. Family branches and the
    // kind walk fall back to the bare token instead of erroring, so
    // they bake (and compute) no E at all.
    let expected_decl = if with_expected {
        let reaches = |from: u32| -> bool {
            if dfa.is_accepting(from) {
                return true;
            }
            let mut seen = vec![false; n];
            seen[from as usize] = true;
            let mut stack = vec![from];
            while let Some(st) = stack.pop() {
                for b in 0..256u32 {
                    let ch = char::from_u32(b).unwrap_or(probe);
                    let nx = dfa.step_sym(st, &ch);
                    if nx != 0 && !seen[nx as usize] {
                        if dfa.is_accepting(nx) {
                            return true;
                        }
                        seen[nx as usize] = true;
                        stack.push(nx);
                    }
                }
            }
            false
        };
        let expected: Vec<TokenStream2> = (0..n)
            .map(|st| {
                // Expected bytes at a scan position: high bytes count
                // only as UTF-8 leads (input is `&str`-backed; a scan
                // position always starts a char).
                let live: Vec<u8> = (0..256u32)
                    .filter(|&b| {
                        if (0x80..0xc2).contains(&b) || b > 0xf4 {
                            return false;
                        }
                        let ch = char::from_u32(b).unwrap_or(probe);
                        let nx = dfa.step_sym(st as u32, &ch);
                        nx != 0 && reaches(nx)
                    })
                    .map(|b| b as u8)
                    .collect();
                byte_set_expr(runtime, live)
            })
            .collect();
        let ename = format_ident!("__PARSO_FAM_E_{tag}");
        quote! {
            #[allow(non_upper_case_globals)]
            const #ename: [#runtime::lex::ByteSet; #n] = [#(#expected),*];
        }
    } else {
        quote! {}
    };
    let decls = quote! {
        #[allow(non_upper_case_globals)]
        const #tname: [u32; #n * 256] = [#(#table),*];
        #[allow(non_upper_case_globals)]
        const #aname: [bool; #n] = [#(#acc),*];
        #expected_decl
    };
    (decls, quote! { #tname }, quote! { #aname }, dfa.start())
}

/// The flat DFA body walk — the one emitter for every exact-body
/// scan (family branches and the standalone arm alike): step the
/// baked byte table while it stays live, remember the last accepting
/// position, then take it — maximal munch by construction. The walk
/// reads the caller's `st` (state), `j` (cursor) and `last`, and
/// binds `end` for `on_success`; the caller declares the three
/// around its own open-check and places its failure action after the
/// walk (the bare-token fallback in the family ladder, the
/// productive-row error in the standalone arm — their declaration
/// order differs, so the shared algorithm starts at the loop, not at
/// the `let`s).
fn emit_dfa_walk(
    table: &TokenStream2,
    acc: &TokenStream2,
    on_success: TokenStream2,
) -> TokenStream2 {
    quote! {
        while j < bytes.len() {
            let ns = #table[st as usize * 256 + bytes[j] as usize];
            if ns == 0 { break; }
            st = ns;
            j += 1;
            if #acc[st as usize] {
                last = ::core::option::Option::Some(j);
            }
        }
        if let ::core::option::Option::Some(end) = last {
            #on_success
        }
    }
}

/// The run-scan SIMD tier: when the consuming crate enables its
/// `simd` feature — visible here as `CARGO_FEATURE_SIMD` at expansion
/// time, because a dependency's features are invisible to proc
/// macros, so format crates forward their own `simd` feature to
/// `parso-core`'s — the class walk becomes one `class_run_end` call:
/// the compare-OR kernel measured **15.2 GiB/s against the table
/// walk's 4.0** on the ideal single-run input (the R7 microbench,
/// docs/middle-end.md). Emission without the feature is byte-
/// identical by construction: none of this is taken.
pub(super) fn simd_enabled() -> bool {
    std::env::var_os("CARGO_FEATURE_SIMD").is_some()
}

/// The kernel call for a run scan starting at `from` (an expression),
/// when the exit set fits the compare-OR cap. `class` is the run's
/// baked 256-entry continuation table (high bytes already folded in —
/// the kernel's sub-width layers walk it one load per byte; `exits`
/// drives the vector compares). The cap mirrors parso-core's
/// `scan::MAX_EXITS` (16) — one vector compare per exit — spelled
/// here because the check runs in this crate at expansion time.
fn simd_run_scan(
    runtime: &TokenStream2,
    run: &parso_core::shape::Run,
    from: TokenStream2,
    class: TokenStream2,
) -> Option<(TokenStream2, TokenStream2)> {
    if !simd_enabled() {
        return None;
    }
    let exits: Vec<u8> = (0u8..128)
        .filter(|b| !run.class.contains(&(*b as char)))
        .collect();
    if exits.len() > 16 {
        return None; // past the kernel's cost bound: the walk stays
    }
    let n = exits.len();
    let high = run.high_continues;
    Some((
        quote! {
            const __PARSO_EXITS: [u8; #n] = [#(#exits),*];
        },
        quote! {
            #from = #runtime::scan::class_run_end(
                bytes,
                #from,
                &#class,
                &__PARSO_EXITS,
                #high,
            )
        },
    ))
}

/// The form of the needle body skip a site wants: the structural
/// arms emit the cfg pair (an avx2 fixed-trip mask accumulation and
/// the portable SWAR under `#[cfg(not(…))]`, labeled `'chunks` so the
/// enclosing `'scan` loop survives either way) with a `matches!`
/// tail; the group member emits the plain SWAR with an inline `!=`
/// chain tail — no cfg, no label, a plain `break` out of its `while`.
enum BodySkipForm {
    CfgAvx2,
    Swar,
}

/// The plain-delimited body skip — the one emitter for the needle
/// chunk scan, the algorithm of `scan_at_plain`: u64 SWAR chunks that
/// contain no needle byte, then a byte tail to the first needle.
///
/// Body skip notes, measured: under avx2 (a consumer opting into
/// `target-cpu=native` or the feature directly) the fixed-trip mask
/// accumulation is the shape LLVM vectorizes to vpcmpeqb +
/// vpmovmskb, 32 bytes per compare group, with trailing_zeros
/// landing on the first needle — otherwise the portable u64 SWAR
/// (`__PARSO_HAS_ZERO` over the needle xor broadcast).
fn emit_body_skip(
    var: &TokenStream2,
    needles: &[u8],
    form: BodySkipForm,
) -> TokenStream2 {
    match form {
        BodySkipForm::CfgAvx2 => {
            let needle = byte_matches(needles, quote! { bytes[#var] });
            quote! {
                #[cfg(target_feature = "avx2")]
                'chunks: while #var + 32 <= bytes.len() {
                    let c = &bytes[#var..#var + 32];
                    let mut mask = 0u32;
                    for k in 0..32 {
                        let b = c[k];
                        mask |= ((#(b == #needles)||*) as u32) << k;
                    }
                    if mask != 0 {
                        #var += mask.trailing_zeros() as usize;
                        break 'chunks;
                    }
                    #var += 32;
                }
                #[cfg(not(target_feature = "avx2"))]
                'chunks: while #var + 8 <= bytes.len() {
                    let mut buf = [0u8; 8];
                    buf.copy_from_slice(&bytes[#var..#var + 8]);
                    let v = u64::from_le_bytes(buf);
                    #(
                        if __PARSO_HAS_ZERO(
                            v ^ (#needles as u64)
                                * 0x0101_0101_0101_0101u64,
                        ) {
                            break 'chunks;
                        }
                    )*
                    #var += 8;
                }
                while #var < bytes.len() && !(#needle) {
                    #var += 1;
                }
            }
        }
        BodySkipForm::Swar => quote! {
            while #var + 8 <= bytes.len() {
                let mut buf = [0u8; 8];
                // The trailing comma is semantically nothing but
                // byte-identity: the group emission carried it, and the
                // dump oracle must stay empty.
                buf.copy_from_slice(&bytes[#var..#var + 8],);
                let v = u64::from_le_bytes(buf);
                #(
                    if __PARSO_HAS_ZERO(
                        v ^ (#needles as u64)
                            * 0x0101_0101_0101_0101u64,
                    ) {
                        break;
                    }
                )*
                #var += 8;
            }
            while #var < bytes.len() #( && bytes[#var] != #needles )* {
                #var += 1;
            }
        },
    }
}

/// One escape rung: a predicate over the bytes after `esc₀` and the
/// cursor advance it commits, resuming the site's body loop. `mark`
/// is the structural arms' alt-close bookkeeping (an escape position
/// is also a close when esc₀ == close₀); the group form passes
/// nothing.
fn escape_check(
    cond: TokenStream2,
    mark: &TokenStream2,
    var: &TokenStream2,
    advance: TokenStream2,
    label: &str,
) -> TokenStream2 {
    let label = syn::Lifetime::new(&format!("'{label}"), proc_macro2::Span::call_site());
    quote! {
        if #cond {
            #mark
            #var += #advance;
            continue #label;
        }
    }
}

/// The escape ladder — the one emitter for the escape dispatch: on
/// the escape mark, try each rung (simple follows, hex runs), then
/// take the site's tail. The structural arm's tail re-verifies the
/// close and errors (`esc₀ == close₀`, SQL `''`); the group's is
/// empty — a locally-failed escape falls through to the close verify,
/// because escapes are a greedy preference, never an exclusion.
fn escape_ladder(
    var: &TokenStream2,
    esc0: u8,
    checks: &[TokenStream2],
    tail: TokenStream2,
) -> TokenStream2 {
    quote! {
        if bytes[#var] == #esc0 {
            #(#checks)*
            #tail
        }
    }
}

/// The exclusion walk-back — the one emitter for the
/// keyword-minus-identifier shrink: after a class run greedily ate a
/// reserved word, give the extent back one byte at a time, re-trying
/// the exact exclusion literals at each length. The structural arm
/// walks the cursor itself (`i`); the group member walks a candidate
/// length (`run_len`) so the trial stays non-destructive — the loop
/// shape is the same either way.
fn emit_shrink_loop(
    label: &str,
    cond: TokenStream2,
    len_expr: &TokenStream2,
    cases: &[(usize, TokenStream2)],
    decrement: TokenStream2,
) -> TokenStream2 {
    let lt = syn::Lifetime::new(&format!("'{label}"), proc_macro2::Span::call_site());
    let (lens, cmps): (Vec<usize>, Vec<TokenStream2>) =
        cases.iter().cloned().unzip();
    quote! {
        #lt: while #cond {
            #(
                if #len_expr == #lens && #cmps {
                    #decrement;
                    continue #lt;
                }
            )*
            break;
        }
    }
}

/// Emits one family dispatch — the one emitter for the whole family
/// trie: the flat match already consumed `prefix[0]`; the body
/// dispatches on the byte after the prefix — literal completions,
/// exact-DFA delimited walks, nested families — with the
/// prefix-alone token as the maximal-munch fallback. `pat` wraps the
/// dispatch as a match arm (the outermost family); a nested family
/// passes `None` — its match hangs on the byte the parent left.
///
/// A family without its own bare token inherits the ancestor's bare
/// code (`outer_bare`): maximal munch falls all the way back (`<!-- x`
/// at EOF degrades to `<` plus words, exactly like the tables). The
/// outermost family has no ancestor, so its caller passes the hard
/// error a bare-less family must raise instead.
fn family_dispatch(
    f: &parso_core::shape::Family,
    runtime: &TokenStream2,
    outer_bare: &TokenStream2,
    pat: Option<&TokenStream2>,
) -> TokenStream2 {
    use parso_core::shape::{Family, FamilyBranch};
    let plen = f.prefix.len();
    let bare: TokenStream2 = match f.bare {
        Some(kind) => quote! {
            out.push((start as u32, (start + #plen) as u32));
            kinds.push(#kind as u8);
            i += #plen;
            continue 'outer;
        },
        None => outer_bare.clone(),
    };
    let mut arms: Vec<TokenStream2> = Vec::new();
    for b in &f.branches {
        let lead = Family::branch_lead(b) as u32 as u8;
        let body = match b {
            FamilyBranch::Lit { kind, lit } => {
                let lb = lit_bytes(lit);
                let len = lit.len();
                let total = plen + len;
                quote! {
                    if bytes.len() - (start + #plen) >= #len
                        && bytes[start + #plen..start + #total] == *#lb
                    {
                        out.push((start as u32, (start + #total) as u32));
                        kinds.push(#kind as u8);
                        i += #total;
                        continue 'outer;
                    }
                    #bare
                }
            }
            FamilyBranch::Delimited { kind, d } => {
                let (decls, table, acc, dstart) =
                    dfa_consts(d, &format!("{kind}"), runtime, false);
                let open_b = lit_bytes(&d.open);
                let open_len = d.open.len();
                let open_end = plen + open_len;
                let walk = emit_dfa_walk(
                    &table,
                    &acc,
                    quote! {
                        out.push((start as u32, end as u32));
                        kinds.push(#kind as u8);
                        i = end;
                        continue 'outer;
                    },
                );
                quote! {
                    #decls
                    if bytes.len() - (start + #plen) >= #open_len
                        && bytes[start + #plen..start + #open_end] == *#open_b
                    {
                        // Exact body·close automaton: walk to the last
                        // accepting position — maximal munch.
                        let mut st: u32 = #dstart;
                        let mut j = start + #open_end;
                        let mut last = ::core::option::Option::None::<usize>;
                        #walk
                    }
                    #bare
                }
            }
            FamilyBranch::Nested(inner) => {
                family_dispatch(inner, runtime, &bare, None)
            }
        };
        arms.push(quote! { #lead => { #body } });
    }
    let dispatch = quote! {
        if start + #plen < bytes.len() {
            match bytes[start + #plen] {
                #(#arms)*
                _ => { #bare }
            }
        } else {
            #bare
        }
    };
    match pat {
        Some(pat) => quote! {
            #pat => {
                #dispatch
            }
        },
        None => dispatch,
    }
}

pub(super) fn structural_arm_code(
    arm: &parso_core::shape::StructuralArm,
    dispatch: &[u8; 256],
    k: usize,
    runtime: &TokenStream2,
) -> TokenStream2 {
    use parso_core::shape::{
        Escape, Run as RunShape, SeqPart, Stage, StructuralArm,
    };
    let pat = arm_pattern(dispatch, k);
    match arm {
        StructuralArm::Lit(lit) => {
            if lit.len() == 1 {
                quote! {
                    #pat => {
                        out.push((start as u32, start as u32 + 1));
                        kinds.push(#k as u8);
                        i += 1;
                        continue 'outer;
                    }
                }
            } else {
                let n = lit.len();
                let cond = inline_starts(
                    quote! { bytes },
                    quote! { i },
                    lit,
                );
                // The mismatch error walks the literal again (cold) —
                // the expected set is the byte at the divergence index,
                // exactly the engine's filtered live row.
                let arr = lit_bytes(lit);
                quote! {
                    #pat => {
                        const LITS: [&[u8]; 1] = [#arr];
                        if #cond {
                            out.push((start as u32, (start + #n) as u32));
                            kinds.push(#k as u8);
                            i += #n;
                        } else {
                            return ::core::result::Result::Err(
                                #runtime::lex::lit_mismatch_error(
                                    &LITS,
                                    bytes,
                                    start,
                                    start,
                                ),
                            );
                        }
                        continue 'outer;
                    }
                }
            }
        }
        StructuralArm::Run(run_shape) => {
            let RunShape { class, excluded, high_continues } = run_shape;
            let m = class_matches(class, quote! { bytes[i] });
            let m = if *high_continues {
                quote! { (#m || bytes[i] >= 128u8) }
            } else {
                m
            };
            // The kernel wants the run's table form — the structural
            // arms carry only the `matches!` predicate, so the table
            // bakes here (high bytes folded in, same as the group
            // arms' `__PARSO_CLASS_*`).
            let table: Vec<bool> = (0..256u32)
                .map(|b| {
                    *high_continues && b >= 128
                        || b < 128 && class.contains(&char::from_u32(b).expect("ascii"))
                })
                .collect();
            let table_lit =
                quote! { [#(#table),*] };
            // The SIMD tier replaces the whole walk (the kernel owns
            // the first byte too — the dispatch arm already proved it
            // a class member, and it is no exit).
            let simd = simd_run_scan(
                runtime,
                run_shape,
                quote! { i },
                table_lit,
            );
            let cases: Vec<(usize, TokenStream2)> = excluded
                .iter()
                .map(|e| {
                    let eb = lit_bytes(e);
                    (e.len(), quote! { bytes[start..i] == *#eb })
                })
                .collect();
            let shrink_code = if cases.is_empty() {
                quote! {}
            } else {
                emit_shrink_loop(
                    "shrink",
                    quote! { i > start },
                    &quote! { i - start },
                    &cases,
                    quote! { i -= 1 },
                )
            };
            let walk = if let Some((decls, call)) = simd {
                quote! {
                    #decls
                    i = #call;
                }
            } else {
                quote! {
                    while i < bytes.len() && #m {
                        i += 1;
                    }
                }
            };
            quote! {
                #pat => {
                    i += 1;
                    #walk
                    #shrink_code
                    out.push((start as u32, i as u32));
                    kinds.push(#k as u8);
                    continue 'outer;
                }
            }
        }
        StructuralArm::Delimited(d) => {
            use parso_core::shape::BodyScan;
            if let BodyScan::Dfa(_) = d.body {
                // Exact-body standalone (entities and other derived
                // shapes): walk the baked automaton to the last
                // accepting position; a failure errors with the
                // death state's productive row — the same set the
                // tables' stuck_error computes. The state declarations
                // sit before the open-check so the error can read the
                // death state and cursor, unlike the family branch.
                let (decls, table, acc, dstart) =
                    dfa_consts(d, "std", runtime, true);
                let open_b = lit_bytes(&d.open);
                let open_n = d.open.len();
                let walk = emit_dfa_walk(
                    &table,
                    &acc,
                    quote! {
                        out.push((start as u32, end as u32));
                        kinds.push(#k as u8);
                        i = end;
                        continue 'outer;
                    },
                );
                return quote! {
                    #pat => {
                        #decls
                        let mut st: u32 = #dstart;
                        let mut j = start + #open_n;
                        let mut last = ::core::option::Option::None::<usize>;
                        if bytes.len() - start >= #open_n
                            && bytes[start..start + #open_n] == *#open_b
                        {
                            #walk
                        }
                        return ::core::result::Result::Err(
                            #runtime::lex::LexError {
                                offset: start,
                                expected: #runtime::lex::Expected::Bytes(
                                    __PARSO_FAM_E_std[st as usize],
                                ),
                                found: bytes.get(j).copied(),
                            },
                        );
                    }
                };
            }
            let open_n = d.open.len();
            let close_n = d.close.len();
            // Baked error data: the open/close literals for lcp walks,
            // the body-continue set, and the escape structure.
            let open_lit = lit_bytes(&d.open);
            let close_lit = lit_bytes(&d.close);
            let body_cont = body_continue_expr(runtime);
            let esc_const = match &d.escapes {
                Some((esc0, kinds)) => {
                    let e0 = *esc0 as u32 as u8;
                    let mut simple: Vec<u8> = Vec::new();
                    let mut hex = Vec::new();
                    for kind in kinds {
                        match kind {
                            Escape::Simple(f) => {
                                simple.extend(f.iter().map(|c| *c as u32 as u8));
                            }
                            Escape::Hex { marker, digits, count } => {
                                let mk = *marker as u32 as u8;
                                let set = byte_set_expr(
                                    runtime,
                                    digits.iter().map(|c| *c as u32 as u8).collect(),
                                );
                                let cnt = *count as u8;
                                hex.push(quote! { (#mk, #set, #cnt) });
                            }
                        }
                    }
                    let simple_set = byte_set_expr(runtime, simple);
                    quote! {
                        const ESC: &#runtime::lex::EscapeSpec =
                            &#runtime::lex::EscapeSpec {
                                esc0: #e0,
                                simple: #simple_set,
                                hex: &[#(#hex),*],
                            };
                    }
                }
                None => quote! {},
            };
            let close_cond = inline_starts(
                quote! { bytes },
                quote! { j },
                &d.close,
            );
            // When esc0 == close0 an escape position is also a valid
            // close: record the last one so an EOF failure can
            // backtrack to the longest accepting close (`'''` lexes as
            // `''` + error, exactly like the tables).
            let esc0_is_close = matches!(&d.escapes, Some((e0, _)) if !d.close.is_empty() && *e0 == d.close[0]);
            let alt_close_decl = if esc0_is_close {
                quote! {
                    let mut alt_close: ::core::option::Option<usize> =
                        ::core::option::Option::None;
                }
            } else {
                quote! {}
            };
            let mark = if esc0_is_close {
                quote! { alt_close = ::core::option::Option::Some(j); }
            } else {
                quote! {}
            };
            let esc_block = match &d.escapes {
                Some((esc0, kinds)) => {
                    let e0 = *esc0 as u32 as u8;
                    let var = quote! { j };
                    let mut checks = Vec::new();
                    for kind in kinds {
                        match kind {
                            Escape::Simple(f) => {
                                let m =
                                    class_matches(f, quote! { bytes[j + 1] });
                                checks.push(escape_check(
                                    quote! { j + 1 < bytes.len() && #m },
                                    &mark,
                                    &var,
                                    quote! { 2 },
                                    "scan",
                                ));
                            }
                            Escape::Hex {
                                marker,
                                digits,
                                count,
                            } => {
                                let mk = *marker as u32 as u8;
                                let n = count;
                                let dm = class_matches(
                                    digits,
                                    quote! { bytes[j + 2 + k] },
                                );
                                checks.push(escape_check(
                                    quote! {
                                        j + 2 + #n <= bytes.len()
                                            && bytes[j + 1] == #mk
                                            && (0..#n).all(|k| #dm)
                                    },
                                    &mark,
                                    &var,
                                    quote! { 2 + #n },
                                    "scan",
                                ));
                            }
                        }
                    }
                    // A locally-failed escape is not fatal when
                    // esc₀ == close₀ (SQL `''`): the close
                    // verify decides.
                    let tail = quote! {
                        if #close_cond {
                            j += #close_n;
                            out.push((start as u32, j as u32));
                            kinds.push(#k as u8);
                            i = j;
                            continue 'outer;
                        }
                        return ::core::result::Result::Err(
                            #runtime::lex::escape_error(
                                ESC,
                                bytes,
                                start,
                                j,
                            ),
                        );
                    };
                    escape_ladder(&var, e0, &checks, tail)
                }
                None => quote! {},
            };
            let open_cond = inline_starts(
                quote! { bytes },
                quote! { i },
                &d.open,
            );
            let body_skip =
                emit_body_skip(&quote! { j }, &d.needles, BodySkipForm::CfgAvx2);
            let alt_fallback = if esc0_is_close {
                let close_at_p = inline_starts(
                    quote! { bytes },
                    quote! { p },
                    &d.close,
                );
                quote! {
                    if let ::core::option::Option::Some(p) = alt_close
                        && #close_at_p
                    {
                        j = p + #close_n;
                        out.push((start as u32, j as u32));
                        kinds.push(#k as u8);
                        i = j;
                        continue 'outer;
                    }
                }
            } else {
                quote! {}
            };
            let open_err = quote! {
                return ::core::result::Result::Err(
                    #runtime::lex::lit_mismatch_error(&[OPEN], bytes, start, start),
                )
            };
            let body_err = quote! {
                return ::core::result::Result::Err(#runtime::lex::LexError {
                    offset: start,
                    expected: #runtime::lex::Expected::Bytes(BODY_CONT),
                    found: None,
                })
            };
            let close_err = quote! {
                return ::core::result::Result::Err(
                    #runtime::lex::lit_mismatch_error(&[CLOSE], bytes, start, j),
                )
            };
            quote! {
                #pat => {
                    const OPEN: &[u8] = #open_lit;
                    const CLOSE: &[u8] = #close_lit;
                    const BODY_CONT: #runtime::lex::ByteSet = #body_cont;
                    #esc_const
                    #alt_close_decl
                    if !(#open_cond) {
                        #open_err
                    }
                    let mut j = i + #open_n;
                    'scan: loop {
                        #body_skip
                        if j >= bytes.len() {
                            #alt_fallback
                            #body_err
                        }
                        #esc_block
                        if #close_cond {
                            j += #close_n;
                            out.push((start as u32, j as u32));
                            kinds.push(#k as u8);
                            i = j;
                            continue 'outer;
                        }
                        #close_err
                    }
                }
            }
        }
        StructuralArm::Family(f) => {
            let plen = f.prefix.len();
            // The outermost family has no ancestor bare to inherit: a
            // bare-less family whose ladder fails outright is a hard
            // error naming the byte after the prefix.
            let bare_err = quote! {
                return ::core::result::Result::Err(
                    #runtime::lex::LexError {
                        offset: start,
                        expected: #runtime::lex::Expected::Unknown,
                        found: ::core::option::Option::Some(bytes[start + #plen - 1]),
                    },
                )
            };
            family_dispatch(f, runtime, &bare_err, Some(&pat))
        }
        StructuralArm::Staged(st) => {
            let mut body: Vec<TokenStream2> = Vec::new();
            for stage in &st.stages {
                match stage {
                    Stage::OptChar(cs) => {
                        let m = class_matches(cs, quote! { bytes[i] });
                        body.push(quote! {
                            if i < bytes.len() && #m {
                                i += 1;
                            }
                        });
                    }
                    Stage::Run(cs) => {
                        let m = class_matches(cs, quote! { bytes[i] });
                        let set = byte_set_expr(
                            runtime,
                            cs.iter().map(|c| *c as u32 as u8).collect(),
                        );
                        body.push(quote! {
                            if i < bytes.len() && #m {
                                i += 1;
                                while i < bytes.len() && #m {
                                    i += 1;
                                }
                            } else {
                                return ::core::result::Result::Err(
                                    #runtime::lex::LexError {
                                        offset: start,
                                        expected: #runtime::lex::Expected::Bytes(#set),
                                        found: bytes.get(i).copied(),
                                    },
                                );
                            }
                        });
                    }
                    Stage::FirstDigit { lit, head, rest } => {
                        let l = *lit as u32 as u8;
                        let hm = class_matches(head, quote! { bytes[i] });
                        let rm = class_matches(rest, quote! { bytes[i] });
                        let mut bytes_set: Vec<u8> =
                            head.iter().map(|c| *c as u32 as u8).collect();
                        bytes_set.push(l);
                        let set = byte_set_expr(runtime, bytes_set);
                        body.push(quote! {
                            if i < bytes.len() && bytes[i] == #l {
                                i += 1;
                            } else if i < bytes.len() && #hm {
                                i += 1;
                                while i < bytes.len() && #rm {
                                    i += 1;
                                }
                            } else {
                                return ::core::result::Result::Err(
                                    #runtime::lex::LexError {
                                        offset: start,
                                        expected: #runtime::lex::Expected::Bytes(#set),
                                        found: bytes.get(i).copied(),
                                    },
                                );
                            }
                        });
                    }
                    Stage::OptSeq(parts) => {
                        let mut pbody: Vec<TokenStream2> = Vec::new();
                        for part in parts {
                            match part {
                                SeqPart::Char(cs) => {
                                    let m = class_matches(
                                        cs,
                                        quote! { bytes[j] },
                                    );
                                    pbody.push(quote! {
                                        if j < bytes.len() && #m {
                                            j += 1;
                                        } else {
                                            break 'parts;
                                        }
                                    });
                                }
                                SeqPart::OptChar(cs) => {
                                    let m = class_matches(
                                        cs,
                                        quote! { bytes[j] },
                                    );
                                    pbody.push(quote! {
                                        if j < bytes.len() && #m {
                                            j += 1;
                                        }
                                    });
                                }
                                SeqPart::Run { class, min1 } => {
                                    let m = class_matches(
                                        class,
                                        quote! { bytes[j] },
                                    );
                                    if *min1 {
                                        pbody.push(quote! {
                                            if j < bytes.len() && #m {
                                                j += 1;
                                                while j < bytes.len()
                                                    && #m
                                                {
                                                    j += 1;
                                                }
                                            } else {
                                                break 'parts;
                                            }
                                        });
                                    } else {
                                        pbody.push(quote! {
                                            if j < bytes.len() && #m {
                                                j += 1;
                                                while j < bytes.len()
                                                    && #m
                                                {
                                                    j += 1;
                                                }
                                            }
                                        });
                                    }
                                }
                            }
                        }
                        body.push(quote! {
                            'parts: {
                                let mut j = i;
                                #(#pbody)*
                                i = j;
                            }
                        });
                    }
                }
            }
            quote! {
                #pat => {
                    #(#body)*
                    out.push((start as u32, i as u32));
                    kinds.push(#k as u8);
                    continue 'outer;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Group emission: one member's maximal-munch trial.

/// Emits one group member's trial for the `lex` group dispatch: a
/// class-run scan with its exclusion walk-back, a literal compare, or
/// a delimited body skip. Members never error — a failed trial leaves
/// `best` untouched and the group falls through to the tables, which
/// are always right. A win stores the kind index in `best` either way
/// — the batch loop pushes it into `kinds` beside the span, the pull
/// core returns it; the trial code itself is shared verbatim.
pub(super) fn emit_group_member(
    m: &parso_core::shape::Member,
    variants: &[&Ident],
    runtime: &TokenStream2,
    tail: Tail,
) -> TokenStream2 {
    use parso_core::shape::Member;
    match m {
        Member::Run { kind, run } => {
            let win = tail.best_value(*kind);
            let table_name = format_ident!("__PARSO_CLASS_{}", variants[*kind]);
            // Walk-back as a loop over the exclusion lengths.
            let cases: Vec<(usize, TokenStream2)> = run
                .excluded
                .iter()
                .map(|e| {
                    let s: String = e.iter().collect();
                    (
                        e.len(),
                        quote! {
                            &bytes[start..start + run_len]
                                == #s.as_bytes()
                        },
                    )
                })
                .collect();
            let shrink = emit_shrink_loop(
                "walk",
                quote! { run_len > 0 },
                &quote! { run_len },
                &cases,
                quote! { run_len -= 1 },
            );
            // The SIMD tier replaces the table walk; the kernel owns
            // the first byte (a zero-length run leaves `best` alone,
            // same as the walk).
            let scan = match simd_run_scan(
                runtime,
                run,
                quote! { start },
                quote! { #table_name },
            ) {
                Some((decls, call)) => quote! {
                    #decls
                    let i = #call;
                },
                None => quote! {
                    let mut i = start;
                    while i < bytes.len()
                        && #table_name[bytes[i] as usize]
                    {
                        i += 1;
                    }
                },
            };
            quote! {{
                #scan
                let mut run_len = i - start;
                #shrink
                if run_len > best_len {
                    best_len = run_len;
                    best = ::core::option::Option::Some(#win);
                }
            }}
        }
        Member::Lit { kind, lit } => {
            let win = tail.best_value(*kind);
            let text: String = lit.iter().collect();
            let len = lit.len();
            quote! {{
                if #len > best_len
                    && bytes.len() - start >= #len
                    && &bytes[start..start + #len]
                        == #text.as_bytes()
                {
                    best_len = #len;
                    best = ::core::option::Option::Some(#win);
                }
            }}
        }
        Member::Delimited { kind, d } => {
            let variant = &variants[*kind];
            let win = tail.best_value(*kind);
            let open_s: String = d.open.iter().collect();
            let close_s: String = d.close.iter().collect();
            let open_len = d.open.len();
            let close_len = d.close.len();
            let close0 = d.close[0] as u32 as u8;
            let needles = &d.needles;

            let escape_code = match &d.escapes {
                None => quote! {},
                Some((esc0, kinds)) => {
                    let esc0 = *esc0 as u32 as u8;
                    let simple = kinds.iter().find_map(|k| match k {
                        parso_core::shape::Escape::Simple(f) => {
                            Some(f.clone())
                        }
                        _ => None,
                    });
                    let hex = kinds.iter().find_map(|k| match k {
                        parso_core::shape::Escape::Hex {
                            marker,
                            digits,
                            count,
                        } => Some((*marker, digits.clone(), *count)),
                        _ => None,
                    });
                    let follow_table = format_ident!(
                        "__PARSO_FOLLOW_{}",
                        variant
                    );
                    let hex_table = format_ident!("__PARSO_HEX_{}", variant);
                    let mut checks = Vec::new();
                    if let Some(_follows) = &simple {
                        checks.push(escape_check(
                            quote! {
                                i + 1 < bytes.len()
                                    && #follow_table[bytes[i + 1] as usize]
                            },
                            &quote! {},
                            &quote! { i },
                            quote! { 2 },
                            "body",
                        ));
                    }
                    if let Some((marker, _digits, count)) = &hex {
                        let marker = *marker as u32 as u8;
                        let count = *count;
                        checks.push(escape_check(
                            quote! {
                                i + 2 + #count <= bytes.len()
                                    && bytes[i + 1] == #marker
                                    && (0..#count).all(|k| {
                                        #hex_table
                                            [bytes[i + 2 + k] as usize]
                                    })
                            },
                            &quote! {},
                            &quote! { i },
                            quote! { 2 + #count },
                            "body",
                        ));
                    }
                    // A locally-failed escape falls through to the
                    // close verify: escapes are a greedy preference,
                    // never an exclusion — so no tail.
                    escape_ladder(&quote! { i }, esc0, &checks, quote! {})
                }
            };

            let body_skip =
                emit_body_skip(&quote! { i }, needles, BodySkipForm::Swar);
            quote! {{
                // Delimited body: verify open, SWAR-skip the
                // body, handle escapes, verify close.
                if bytes.len() - start >= #open_len
                    && &bytes[start..start + #open_len]
                        == #open_s.as_bytes()
                {
                    let mut i = start + #open_len;
                    let mut done = false;
                    'body: loop {
                        #body_skip
                        if i >= bytes.len() {
                            break 'body;
                        }
                        #escape_code
                        if bytes[i] == #close0
                            && i + #close_len <= bytes.len()
                            && &bytes[i..i + #close_len]
                                == #close_s.as_bytes()
                        {
                            i += #close_len;
                            done = true;
                            break 'body;
                        }
                        break 'body;
                    }
                    let len = i - start;
                    if done && len > best_len {
                        best_len = len;
                        best = ::core::option::Option::Some(
                            #win,
                        );
                    }
                }
            }}
        }
    }
}
