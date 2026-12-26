//! AOT `WalkIr` tape walker for predictive `parse_kinds`.
//!
//! When a direct-coded grammar is purely predictive (`!LrSubwalk`) and compact,
//! `parse_kinds` runs this generated structured walker directly over dense
//! token kinds instead of the LR(1) state-machine loop. On refusal it calls
//! `__parso_error(kinds, pos)`, keeping exact LR diagnostics.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use parso_core::walk_ir::{DispatchEntry, FollowRef, Op, ReduceSchedule, SccKind, WalkIr};
use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};

const MAX_WIR_NTS: usize = 256;
const MAX_WIR_RULES: usize = 512;

/// Whether `wir` is eligible for the AOT `WalkIr` `parse_kinds` backend.
pub(super) fn eligible(wir: &WalkIr) -> bool {
    wir.nts.len() <= MAX_WIR_NTS
        && wir.rules.len() <= MAX_WIR_RULES
        && wir.mask_words == 1
        && wir.nts.iter().all(|nt| nt.scc_kind != SccKind::LrSubwalk)
}

#[derive(Clone, Copy)]
enum LeafKind {
    Uncond { rule: u32 },
    Lazy { rule: u32, mask_id: u32 },
}

fn nt_dispatch(wir: &WalkIr, nt: u32) -> &[DispatchEntry] {
    let np = wir.nts[nt as usize];
    let start = np.dispatch_start as usize;
    &wir.dispatch[start..start + np.dispatch_len as usize]
}

fn rule_ops(wir: &WalkIr, rule: u32) -> &[Op] {
    let rp = wir.rules[rule as usize];
    let start = rp.ops_start as usize;
    &wir.ops[start..start + rp.ops_len as usize]
}

fn frame_ops(wir: &WalkIr, frame_id: u32) -> &[Op] {
    let fp = wir.frames[frame_id as usize];
    let start = fp.resume_ops_start as usize;
    &wir.resume_ops[start..start + fp.resume_ops_len as usize]
}

fn follow_uses_union(ops: &[Op]) -> bool {
    ops.iter().any(|op| {
        matches!(
            op,
            Op::EmptyChild { follow: FollowRef::Union(_), .. }
                | Op::CallAcyclic { follow: FollowRef::Union(_), .. }
                | Op::CallMachine { follow: FollowRef::Union(_), .. }
                | Op::CallLrSubwalk { follow: FollowRef::Union(_), .. }
                | Op::TailJump { follow: FollowRef::Union(_), .. }
                | Op::PushFrame { follow: FollowRef::Union(_), .. }
        )
    })
}

fn leaf_rule_of(wir: &WalkIr, target_nt: u32, rule: u32) -> Option<LeafKind> {
    if wir.nts[target_nt as usize].nullable_rule == Some(rule) {
        return None;
    }
    let ops = rule_ops(wir, rule);
    let mut non_begin = ops.iter().filter(|op| !matches!(op, Op::Begin { .. }));
    match (non_begin.next(), non_begin.next(), non_begin.next(), non_begin.next()) {
        (Some(Op::Shift { .. }), Some(Op::Close { rule: r, .. }), None, None) if *r == rule => {
            Some(LeafKind::Uncond { rule: *r })
        }
        (Some(Op::Shift { .. }), Some(Op::Need { mask_id }), Some(Op::Close { rule: r, .. }), None) if *r == rule => {
            Some(LeafKind::Lazy { rule: *r, mask_id: *mask_id })
        }
        _ => None,
    }
}

fn col_kind_pat(eof_col: usize, col: usize) -> TokenStream2 {
    if col == eof_col {
        quote! { __PARSO_EOF }
    } else {
        let ident = format_ident!("__PARSO_KIND_{}", col);
        quote! { #ident }
    }
}

fn test_static_mask(wir: &WalkIr, mask_id: u32, la: &Ident) -> TokenStream2 {
    let eof_col = wir.eof_col as usize;
    let word = wir.masks[mask_id as usize];
    let pats: Vec<TokenStream2> = (0..=eof_col)
        .filter(|&c| ((word >> c) & 1) != 0)
        .map(|c| col_kind_pat(eof_col, c))
        .collect();
    if pats.is_empty() {
        quote! { false }
    } else {
        quote! { ::core::matches!(#la, #(#pats)|*) }
    }
}

fn test_follow_ref(wir: &WalkIr, follow: FollowRef, la: &Ident, cur_follow: &Ident) -> TokenStream2 {
    match follow {
        FollowRef::Static(m) => test_static_mask(wir, m, la),
        FollowRef::Union(m) => {
            let word = wir.masks[m as usize];
            if word == 0 {
                quote! { __wir_in_mask(#la, #cur_follow) }
            } else {
                quote! { __wir_in_mask(#la, #cur_follow | #word) }
            }
        }
    }
}

fn eval_follow_val(wir: &WalkIr, follow: FollowRef, cur_follow: &Ident) -> TokenStream2 {
    match follow {
        FollowRef::Static(m) => {
            let word = wir.masks[m as usize];
            quote! { #word }
        }
        FollowRef::Union(m) => {
            let word = wir.masks[m as usize];
            if word == 0 {
                quote! { #cur_follow }
            } else {
                quote! { (#cur_follow | #word) }
            }
        }
    }
}

fn group_dispatch_by_rule(entries: &[DispatchEntry]) -> Vec<(u32, Vec<u32>)> {
    let mut grouped: Vec<(u32, Vec<u32>)> = Vec::new();
    for entry in entries {
        match grouped.iter_mut().find(|(r, _)| *r == entry.rule) {
            Some((_, cols)) => cols.push(entry.col),
            None => grouped.push((entry.rule, vec![entry.col])),
        }
    }
    grouped
}

/// Emits the AOT `WalkIr` tape walker helpers and `__wir_parse_kinds`.
pub(super) fn emit_walk_kinds(wir: &WalkIr, runtime: &TokenStream2) -> TokenStream2 {
    let eof_col = wir.eof_col as usize;
    let n_nts = wir.nts.len();
    let n_rules = wir.rules.len();

    let mut rules_by_nt: Vec<Vec<u32>> = vec![Vec::new(); n_nts];
    for r in 1..n_rules {
        rules_by_nt[wir.rules[r].lhs as usize].push(r as u32);
    }

    let mut nt_needs_follow: Vec<bool> = (0..n_nts)
        .map(|a| {
            wir.nts[a].needs_follow
                || rules_by_nt[a].iter().any(|&r| follow_uses_union(rule_ops(wir, r)))
        })
        .collect();

    let mut scc_nts: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut scc_kind: BTreeMap<u32, SccKind> = BTreeMap::new();
    for a in 0..n_nts {
        let np = wir.nts[a];
        scc_nts.entry(np.scc).or_default().push(a as u32);
        scc_kind.entry(np.scc).or_insert(np.scc_kind);
    }

    let mut collect_tail_rules: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut multi_rule_collect = false;
    for a in 0..n_nts {
        if wir.nts[a].scc_kind == SccKind::CollectLoop {
            let tails: Vec<u32> = rules_by_nt[a]
                .iter()
                .copied()
                .filter(|&r| {
                    matches!(
                        rule_ops(wir, r).last(),
                        Some(Op::TailJump { nt, .. }) if *nt as usize == a
                    )
                })
                .collect();
            if tails.len() > 1 {
                multi_rule_collect = true;
            }
            collect_tail_rules.insert(a as u32, tails);
        }
    }

    let has_cyclic = scc_kind.values().any(|&k| k == SccKind::Cyclic);
    let needs_stack = has_cyclic || multi_rule_collect;

    // Collect frames and follow requirements per cyclic SCC.
    let mut cyclic_frames: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut cyclic_entries: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut cyclic_needs_follow: BTreeMap<u32, bool> = BTreeMap::new();
    let mut push_targets: BTreeSet<u32> = BTreeSet::new();
    let mut frame_saves_follow: Vec<bool> = vec![false; wir.frames.len()];

    for (&scc, nts) in &scc_nts {
        if scc_kind[&scc] != SccKind::Cyclic {
            continue;
        }
        let mut seen_frames: BTreeSet<u32> = BTreeSet::new();
        let mut q: VecDeque<u32> = VecDeque::new();
        let mut needs_f = nts.iter().any(|&a| nt_needs_follow[a as usize]);
        for &a in nts {
            for &r in &rules_by_nt[a as usize] {
                let ops = rule_ops(wir, r);
                needs_f |= follow_uses_union(ops);
                for op in ops {
                    if let Op::PushFrame { frame_id, target_nt, .. } = *op {
                        push_targets.insert(target_nt);
                        if seen_frames.insert(frame_id) {
                            q.push_back(frame_id);
                        }
                    }
                }
            }
        }
        while let Some(fid) = q.pop_front() {
            let fops = frame_ops(wir, fid);
            let uses_u = follow_uses_union(fops);
            frame_saves_follow[fid as usize] = uses_u;
            needs_f |= uses_u;
            for op in fops {
                if let Op::PushFrame { frame_id, target_nt, .. } = *op {
                    push_targets.insert(target_nt);
                    if seen_frames.insert(frame_id) {
                        q.push_back(frame_id);
                    }
                }
            }
        }
        cyclic_frames.insert(scc, seen_frames.into_iter().collect());
        cyclic_needs_follow.insert(scc, needs_f);
        cyclic_entries.insert(scc, BTreeSet::new());
    }

    // Propagate follow-save demand transitively through PushFrame chains in
    // continuation frames and back to the owning nonterminals.
    let mut fchanged = true;
    while fchanged {
        fchanged = false;
        for (&scc, fids) in &cyclic_frames {
            for &fid in fids {
                if frame_saves_follow[fid as usize] {
                    continue;
                }
                let fops = frame_ops(wir, fid);
                if fops.iter().any(|op| {
                    matches!(op, Op::PushFrame { frame_id, .. } if frame_saves_follow[*frame_id as usize])
                }) {
                    frame_saves_follow[fid as usize] = true;
                    *cyclic_needs_follow.get_mut(&scc).unwrap() = true;
                    fchanged = true;
                }
            }
        }
        for a in 0..n_nts {
            if nt_needs_follow[a] {
                continue;
            }
            if rules_by_nt[a].iter().any(|&r| {
                rule_ops(wir, r).iter().any(|op| {
                    matches!(op, Op::PushFrame { frame_id, .. } if frame_saves_follow[*frame_id as usize])
                })
            }) {
                nt_needs_follow[a] = true;
                if wir.nts[a].scc_kind == SccKind::Cyclic {
                    *cyclic_needs_follow.get_mut(&wir.nts[a].scc).unwrap() = true;
                }
                fchanged = true;
            }
        }
    }

    if wir.nts[wir.start as usize].scc_kind == SccKind::Cyclic {
        cyclic_entries
            .get_mut(&wir.nts[wir.start as usize].scc)
            .unwrap()
            .insert(wir.start);
    }
    for op in wir.ops.iter().chain(wir.resume_ops.iter()) {
        if let Op::CallMachine { nt, .. } = *op {
            let scc = wir.nts[nt as usize].scc;
            if let Some(set) = cyclic_entries.get_mut(&scc) {
                set.insert(nt);
            }
        }
    }

    let any_needs_follow = nt_needs_follow.iter().any(|&b| b)
        || cyclic_needs_follow.values().any(|&b| b);

    let follow_ident = format_ident!("cur_follow");
    let la_ident = format_ident!("la");

    let emit_ops = |ops: &[Op], skip_first_shift: bool| -> TokenStream2 {
        let mut stmts: Vec<TokenStream2> = Vec::new();
        let mut skipped = false;
        for op in ops {
            match *op {
                Op::Begin { .. } => {}
                Op::Shift { col, .. } => {
                    if skip_first_shift && !skipped {
                        skipped = true;
                        stmts.push(quote! { *pos += 1; });
                    } else {
                        let pat = col_kind_pat(eof_col, col as usize);
                        stmts.push(quote! {
                            if kinds.get(*pos).copied() != ::core::option::Option::Some(#pat as u8) {
                                return false;
                            }
                            *pos += 1;
                        });
                    }
                }
                Op::LeafChild { col, rule, .. } => {
                    let rule_u16 = rule as u16;
                    let lazy_check = match wir.rules[rule as usize].schedule {
                        ReduceSchedule::Lazy(mask_id) => {
                            let check = test_static_mask(wir, mask_id, &la_ident);
                            quote! {
                                let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                                if !(#check) {
                                    return false;
                                }
                            }
                        }
                        ReduceSchedule::Eager | ReduceSchedule::Empty => quote! {},
                    };
                    if skip_first_shift && !skipped {
                        skipped = true;
                        stmts.push(quote! {
                            *pos += 1;
                            #lazy_check
                            tape.push(#runtime::tape::Reduction {
                                rule: #runtime::lr::RuleId(#rule_u16),
                                end: *pos as u32,
                            });
                        });
                    } else {
                        let pat = col_kind_pat(eof_col, col as usize);
                        stmts.push(quote! {
                            if kinds.get(*pos).copied() != ::core::option::Option::Some(#pat as u8) {
                                return false;
                            }
                            *pos += 1;
                            #lazy_check
                            tape.push(#runtime::tape::Reduction {
                                rule: #runtime::lr::RuleId(#rule_u16),
                                end: *pos as u32,
                            });
                        });
                    }
                }
                Op::EmptyChild { rule, follow, .. } => {
                    skipped = true;
                    let rule_u16 = rule as u16;
                    let check = test_follow_ref(wir, follow, &la_ident, &follow_ident);
                    stmts.push(quote! {
                        let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                        if !(#check) {
                            return false;
                        }
                        tape.push(#runtime::tape::Reduction {
                            rule: #runtime::lr::RuleId(#rule_u16),
                            end: *pos as u32,
                        });
                    });
                }
                Op::CallAcyclic { nt, follow, .. } => {
                    skipped = true;
                    let callee = format_ident!("__wir_nt_{}", nt);
                    let f_arg = if nt_needs_follow[nt as usize] {
                        let fv = eval_follow_val(wir, follow, &follow_ident);
                        quote! { , #fv }
                    } else {
                        quote! {}
                    };
                    let s_arg = if needs_stack { quote! { , stack } } else { quote! {} };
                    stmts.push(quote! {
                        if !#callee(kinds, pos #f_arg #s_arg, tape) {
                            return false;
                        }
                    });
                }
                Op::CallMachine { nt, follow, .. } => {
                    skipped = true;
                    let scc = wir.nts[nt as usize].scc;
                    let callee = format_ident!("__wir_scc_{}", scc);
                    let f_arg = if cyclic_needs_follow.get(&scc).copied().unwrap_or(false) {
                        let fv = eval_follow_val(wir, follow, &follow_ident);
                        quote! { , #fv }
                    } else {
                        quote! {}
                    };
                    stmts.push(quote! {
                        if !#callee(kinds, pos, #nt #f_arg, stack, tape) {
                            return false;
                        }
                    });
                }
                Op::Need { mask_id } => {
                    skipped = true;
                    let check = test_static_mask(wir, mask_id, &la_ident);
                    stmts.push(quote! {
                        let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                        if !(#check) {
                            return false;
                        }
                    });
                }
                Op::Close { rule, .. } => {
                    let rule_u16 = rule as u16;
                    stmts.push(quote! {
                        tape.push(#runtime::tape::Reduction {
                            rule: #runtime::lr::RuleId(#rule_u16),
                            end: *pos as u32,
                        });
                    });
                }
                Op::CallLrSubwalk { .. } | Op::TailJump { .. } | Op::PushFrame { .. } => {
                    unreachable!("control-flow op emitted outside its handler: {op:?}");
                }
            }
        }
        quote! { #(#stmts)* }
    };

    let emit_push_frame = |frame_id: u32, target_nt: u32, follow: FollowRef, on_inline: TokenStream2| -> TokenStream2 {
        let np = wir.nts[target_nt as usize];
        let save_f = frame_saves_follow[frame_id as usize];
        let target_needs_f = nt_needs_follow[target_nt as usize];
        let save_stmt = if save_f {
            quote! {
                stack.push(#follow_ident as u32);
                stack.push((#follow_ident >> 32) as u32);
            }
        } else {
            quote! {}
        };
        let update_follow = if target_needs_f {
            let fv = eval_follow_val(wir, follow, &follow_ident);
            quote! { #follow_ident = #fv; }
        } else {
            quote! {}
        };
        let enter_fn = format_ident!("__wir_enter_{}", target_nt);
        let miss_arm = if let Some(er) = np.empty_rule {
            let er_u16 = er as u16;
            let check = test_follow_ref(wir, follow, &la_ident, &follow_ident);
            quote! {
                0 => {
                    if !(#check) {
                        return false;
                    }
                    tape.push(#runtime::tape::Reduction {
                        rule: #runtime::lr::RuleId(#er_u16),
                        end: *pos as u32,
                    });
                    inline_frame = ::core::option::Option::Some(#frame_id);
                    #on_inline
                }
            }
        } else if let Some(nr) = np.nullable_rule {
            let check = test_follow_ref(wir, follow, &la_ident, &follow_ident);
            quote! {
                0 => {
                    if !(#check) {
                        return false;
                    }
                    #save_stmt
                    stack.push(#frame_id);
                    #update_follow
                    cur_rule = #nr;
                    continue 'run_rule;
                }
            }
        } else {
            quote! { 0 => return false, }
        };
        quote! {
            let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
            match #enter_fn(kinds, pos, #la_ident, tape) {
                1 => {
                    inline_frame = ::core::option::Option::Some(#frame_id);
                    #on_inline
                }
                #miss_arm
                2 => return false,
                code => {
                    #save_stmt
                    stack.push(#frame_id);
                    #update_follow
                    cur_rule = code - 3;
                    continue 'run_rule;
                }
            }
        }
    };

    let emit_tail_jump = |target_nt: u32, follow: FollowRef| -> TokenStream2 {
        let np = wir.nts[target_nt as usize];
        let update_follow = if nt_needs_follow[target_nt as usize] {
            let fv = eval_follow_val(wir, follow, &follow_ident);
            quote! { #follow_ident = #fv; }
        } else {
            quote! {}
        };
        let grouped = group_dispatch_by_rule(nt_dispatch(wir, target_nt));
        let arms = grouped.into_iter().map(|(r, cols)| {
            let pats: Vec<TokenStream2> = cols.into_iter().map(|c| col_kind_pat(eof_col, c as usize)).collect();
            quote! {
                #(#pats)|* => {
                    #update_follow
                    cur_rule = #r;
                    continue 'run_rule;
                }
            }
        });
        let miss_arm = if let Some(mr) = np.empty_rule.or(np.nullable_rule) {
            let check = test_follow_ref(wir, follow, &la_ident, &follow_ident);
            quote! {
                _ => {
                    if !(#check) {
                        return false;
                    }
                    #update_follow
                    cur_rule = #mr;
                    continue 'run_rule;
                }
            }
        } else {
            quote! { _ => return false, }
        };
        quote! {
            let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
            match #la_ident {
                #(#arms)*
                #miss_arm
            }
        }
    };

    let stack_param = if needs_stack {
        quote! { , stack: &mut ::std::vec::Vec<u32> }
    } else {
        quote! {}
    };

    let mut fns: Vec<TokenStream2> = Vec::new();

    if any_needs_follow {
        fns.push(quote! {
            #[inline]
            fn __wir_in_mask(la: u16, mask: u64) -> bool {
                let col = if la == __PARSO_EOF { #eof_col } else { __PARSO_COL[la as usize] as usize };
                col <= #eof_col && ((mask >> col) & 1) != 0
            }
        });
    }

    if needs_stack {
        fns.push(quote! {
            ::std::thread_local! {
                static __WIR_STACK: ::core::cell::Cell<::std::vec::Vec<u32>> =
                    const { ::core::cell::Cell::new(::std::vec::Vec::new()) };
            }
        });
    }

    // Factor PushFrame entry dispatch once per cyclic target NT.
    for &target_nt in &push_targets {
        let enter_fn = format_ident!("__wir_enter_{}", target_nt);
        let grouped = group_dispatch_by_rule(nt_dispatch(wir, target_nt));
        let arms = grouped.into_iter().map(|(r, cols)| {
            let pats: Vec<TokenStream2> = cols.into_iter().map(|c| col_kind_pat(eof_col, c as usize)).collect();
            let body = if let Some(leaf) = leaf_rule_of(wir, target_nt, r) {
                match leaf {
                    LeafKind::Uncond { rule: lr } => {
                        let lr_u16 = lr as u16;
                        quote! {
                            *pos += 1;
                            tape.push(#runtime::tape::Reduction {
                                rule: #runtime::lr::RuleId(#lr_u16),
                                end: *pos as u32,
                            });
                            1
                        }
                    }
                    LeafKind::Lazy { rule: lr, mask_id } => {
                        let lr_u16 = lr as u16;
                        let check = test_static_mask(wir, mask_id, &la_ident);
                        quote! {
                            *pos += 1;
                            let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                            if !(#check) {
                                return 2;
                            }
                            tape.push(#runtime::tape::Reduction {
                                rule: #runtime::lr::RuleId(#lr_u16),
                                end: *pos as u32,
                            });
                            1
                        }
                    }
                }
            } else {
                let code = r + 3;
                quote! { #code }
            };
            quote! { #(#pats)|* => { #body } }
        });
        fns.push(quote! {
            #[inline]
            #[allow(dead_code, unused_variables, unreachable_patterns)]
            fn #enter_fn(
                kinds: &[u8],
                pos: &mut usize,
                #la_ident: u16,
                tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
            ) -> u32 {
                match #la_ident {
                    #(#arms)*
                    _ => 0,
                }
            }
        });
    }

    // Emit Acyclic and CollectLoop functions.
    for a in 0..n_nts {
        let np = wir.nts[a];
        let fn_name = format_ident!("__wir_nt_{}", a);
        let follow_param = if nt_needs_follow[a] {
            quote! { , #follow_ident: u64 }
        } else {
            quote! {}
        };
        match np.scc_kind {
            SccKind::Acyclic => {
                let grouped = group_dispatch_by_rule(nt_dispatch(wir, a as u32));
                let arms = grouped.into_iter().map(|(r, cols)| {
                    let pats: Vec<TokenStream2> = cols.into_iter().map(|c| col_kind_pat(eof_col, c as usize)).collect();
                    let body = emit_ops(rule_ops(wir, r), np.nullable_rule != Some(r));
                    quote! { #(#pats)|* => { #body } }
                });
                let miss_arm = if let Some(mr) = np.empty_rule.or(np.nullable_rule) {
                    let body = emit_ops(rule_ops(wir, mr), false);
                    quote! {
                        _ => {
                            if !__wir_in_mask(#la_ident, #follow_ident) {
                                return false;
                            }
                            #body
                        }
                    }
                } else {
                    quote! { _ => return false, }
                };
                fns.push(quote! {
                    #[inline]
                    #[allow(dead_code, unused_variables, unreachable_patterns)]
                    fn #fn_name(
                        kinds: &[u8],
                        pos: &mut usize
                        #follow_param
                        #stack_param,
                        tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
                    ) -> bool {
                        let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                        match #la_ident {
                            #(#arms)*
                            #miss_arm
                        }
                        true
                    }
                });
            }
            SccKind::CollectLoop => {
                let follow_param = if nt_needs_follow[a] {
                    quote! { , mut #follow_ident: u64 }
                } else {
                    quote! {}
                };
                let tails = &collect_tail_rules[&(a as u32)];
                let single_tail = (tails.len() == 1).then(|| tails[0]);
                let grouped = group_dispatch_by_rule(nt_dispatch(wir, a as u32));
                let arms = grouped.into_iter().map(|(r, cols)| {
                    let pats: Vec<TokenStream2> = cols.into_iter().map(|c| col_kind_pat(eof_col, c as usize)).collect();
                    let skip_first = np.nullable_rule != Some(r);
                    let body = if tails.contains(&r) {
                        let ops = rule_ops(wir, r);
                        let prefix = emit_ops(&ops[..ops.len() - 1], skip_first);
                        let update_f = if nt_needs_follow[a]
                            && let Some(Op::TailJump { follow, .. }) = ops.last().copied()
                        {
                            let fv = eval_follow_val(wir, follow, &follow_ident);
                            quote! { #follow_ident = #fv; }
                        } else {
                            quote! {}
                        };
                        if single_tail.is_some() {
                            quote! {
                                #prefix
                                #update_f
                                count += 1;
                                continue 'collect;
                            }
                        } else {
                            quote! {
                                #prefix
                                #update_f
                                stack.push(#r);
                                continue 'collect;
                            }
                        }
                    } else {
                        let full = emit_ops(rule_ops(wir, r), skip_first);
                        quote! {
                            #full
                            break 'collect;
                        }
                    };
                    quote! { #(#pats)|* => { #body } }
                });
                let miss_arm = if let Some(mr) = np.empty_rule.or(np.nullable_rule) {
                    let body = emit_ops(rule_ops(wir, mr), false);
                    quote! {
                        _ => {
                            if !__wir_in_mask(#la_ident, #follow_ident) {
                                return false;
                            }
                            #body
                            break 'collect;
                        }
                    }
                } else {
                    quote! { _ => return false, }
                };
                let (init, unwind) = if let Some(r_cons) = single_tail {
                    let r_cons_u16 = r_cons as u16;
                    let lazy_check = match wir.rules[r_cons as usize].schedule {
                        ReduceSchedule::Lazy(m) => {
                            let check = test_static_mask(wir, m, &la_ident);
                            quote! {
                                let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                                if !(#check) {
                                    return false;
                                }
                            }
                        }
                        _ => quote! {},
                    };
                    (
                        quote! { let mut count: usize = 0; },
                        quote! {
                            if count > 0 {
                                #lazy_check
                                let red = #runtime::tape::Reduction {
                                    rule: #runtime::lr::RuleId(#r_cons_u16),
                                    end: *pos as u32,
                                };
                                tape.resize(tape.len() + count, red);
                            }
                        },
                    )
                } else {
                    let any_lazy = tails
                        .iter()
                        .any(|&r| matches!(wir.rules[r as usize].schedule, ReduceSchedule::Lazy(_)));
                    let lazy_match = if any_lazy {
                        let lazy_arms = tails.iter().filter_map(|&r| match wir.rules[r as usize].schedule {
                            ReduceSchedule::Lazy(m) => {
                                let check = test_static_mask(wir, m, &la_ident);
                                Some(quote! {
                                    #r => {
                                        let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                                        if !(#check) {
                                            return false;
                                        }
                                    }
                                })
                            }
                            _ => None,
                        });
                        quote! {
                            match r {
                                #(#lazy_arms)*
                                _ => {}
                            }
                        }
                    } else {
                        quote! {}
                    };
                    (
                        quote! { let base = stack.len(); },
                        quote! {
                            let end = *pos as u32;
                            while stack.len() > base {
                                let r = stack.pop().unwrap();
                                #lazy_match
                                tape.push(#runtime::tape::Reduction {
                                    rule: #runtime::lr::RuleId(r as u16),
                                    end,
                                });
                            }
                        },
                    )
                };
                fns.push(quote! {
                    #[allow(dead_code, unused_variables, unreachable_patterns)]
                    fn #fn_name(
                        kinds: &[u8],
                        pos: &mut usize
                        #follow_param
                        #stack_param,
                        tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
                    ) -> bool {
                        #init
                        'collect: loop {
                            let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                            match #la_ident {
                                #(#arms)*
                                #miss_arm
                            }
                        }
                        #unwind
                        true
                    }
                });
            }
            SccKind::TailLoop | SccKind::Cyclic | SccKind::LrSubwalk => {}
        }
    }

    // Emit Cyclic SCC machines.
    for (&scc, nts) in &scc_nts {
        if scc_kind[&scc] != SccKind::Cyclic {
            continue;
        }
        let fn_name = format_ident!("__wir_scc_{}", scc);
        let scc_needs_f = cyclic_needs_follow[&scc];
        let follow_param = if scc_needs_f {
            quote! { , mut #follow_ident: u64 }
        } else {
            quote! {}
        };
        let entries = &cyclic_entries[&scc];
        let dispatch_entry_nt = |a: u32| -> TokenStream2 {
            let np = wir.nts[a as usize];
            let grouped = group_dispatch_by_rule(nt_dispatch(wir, a));
            let arms = grouped.into_iter().map(|(r, cols)| {
                let pats: Vec<TokenStream2> = cols.into_iter().map(|c| col_kind_pat(eof_col, c as usize)).collect();
                quote! { #(#pats)|* => #r, }
            });
            let miss_arm = if let Some(mr) = np.empty_rule.or(np.nullable_rule) {
                quote! {
                    _ => {
                        if !__wir_in_mask(#la_ident, #follow_ident) {
                            return false;
                        }
                        #mr
                    }
                }
            } else {
                quote! { _ => return false, }
            };
            quote! {
                match #la_ident {
                    #(#arms)*
                    #miss_arm
                }
            }
        };
        let init_rule = if entries.len() == 1 {
            let &only = entries.iter().next().unwrap();
            dispatch_entry_nt(only)
        } else {
            let e_arms = entries.iter().map(|&a| {
                let body = dispatch_entry_nt(a);
                quote! { #a => #body, }
            });
            quote! {
                match entry_nt {
                    #(#e_arms)*
                    _ => ::core::unreachable!("invalid cyclic entry"),
                }
            }
        };

        let mut rule_arms: Vec<TokenStream2> = Vec::new();
        for &a in nts {
            let np = wir.nts[a as usize];
            for &r in &rules_by_nt[a as usize] {
                let ops = rule_ops(wir, r);
                let skip_first = np.nullable_rule != Some(r);
                let body = match ops.last().copied() {
                    Some(Op::PushFrame { frame_id, target_nt, follow }) => {
                        let prefix = emit_ops(&ops[..ops.len() - 1], skip_first);
                        let pf = emit_push_frame(frame_id, target_nt, follow, quote! {});
                        quote! {
                            #prefix
                            #pf
                        }
                    }
                    Some(Op::TailJump { nt, follow }) => {
                        let prefix = emit_ops(&ops[..ops.len() - 1], skip_first);
                        let tj = emit_tail_jump(nt, follow);
                        quote! {
                            #prefix
                            #tj
                        }
                    }
                    _ => emit_ops(ops, skip_first),
                };
                rule_arms.push(quote! { #r => { #body } });
            }
        }

        let mut frame_arms: Vec<TokenStream2> = Vec::new();
        for &fid in &cyclic_frames[&scc] {
            let fops = frame_ops(wir, fid);
            let restore = if frame_saves_follow[fid as usize] {
                quote! {
                    if from_stack {
                        let hi = stack.pop().unwrap() as u64;
                        let lo = stack.pop().unwrap() as u64;
                        #follow_ident = (hi << 32) | lo;
                    }
                }
            } else {
                quote! {}
            };
            let body = match fops.last().copied() {
                Some(Op::PushFrame { frame_id, target_nt, follow }) => {
                    let prefix = emit_ops(&fops[..fops.len() - 1], false);
                    let pf = emit_push_frame(frame_id, target_nt, follow, quote! { continue 'resume; });
                    quote! {
                        #prefix
                        #pf
                    }
                }
                Some(Op::TailJump { nt, follow }) => {
                    let prefix = emit_ops(&fops[..fops.len() - 1], false);
                    let tj = emit_tail_jump(nt, follow);
                    quote! {
                        #prefix
                        #tj
                    }
                }
                _ => {
                    let all = emit_ops(fops, false);
                    quote! {
                        #all
                        continue 'resume;
                    }
                }
            };
            frame_arms.push(quote! {
                #fid => {
                    #restore
                    #body
                }
            });
        }

        fns.push(quote! {
            #[allow(dead_code, unused_variables, unused_mut, unreachable_patterns, unreachable_code)]
            fn #fn_name(
                kinds: &[u8],
                pos: &mut usize,
                entry_nt: u32
                #follow_param,
                stack: &mut ::std::vec::Vec<u32>,
                tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
            ) -> bool {
                let base = stack.len();
                let mut inline_frame: ::core::option::Option<u32> = ::core::option::Option::None;
                let #la_ident = kinds.get(*pos).map_or(__PARSO_EOF, |&k| k as u16);
                let mut cur_rule: u32 = #init_rule;
                'run_rule: loop {
                    match cur_rule {
                        #(#rule_arms)*
                        _ => ::core::unreachable!("invalid rule in cyclic SCC"),
                    }
                    'resume: loop {
                        let (frame, from_stack) = match inline_frame.take() {
                            ::core::option::Option::Some(f) => (f, false),
                            ::core::option::Option::None => {
                                if stack.len() == base {
                                    return true;
                                }
                                (stack.pop().unwrap(), true)
                            }
                        };
                        match frame {
                            #(#frame_arms)*
                            _ => ::core::unreachable!("invalid continuation frame"),
                        }
                    }
                }
            }
        });
    }

    let start_nt = wir.start;
    let start_eof_mask: u64 = 1u64 << eof_col;
    let call_start = match wir.nts[start_nt as usize].scc_kind {
        SccKind::Cyclic => {
            let scc = wir.nts[start_nt as usize].scc;
            let callee = format_ident!("__wir_scc_{}", scc);
            let f_arg = if cyclic_needs_follow[&scc] {
                quote! { , #start_eof_mask }
            } else {
                quote! {}
            };
            quote! { #callee(kinds, &mut pos, #start_nt #f_arg, &mut stack, tape) }
        }
        _ => {
            let callee = format_ident!("__wir_nt_{}", start_nt);
            let f_arg = if nt_needs_follow[start_nt as usize] {
                quote! { , #start_eof_mask }
            } else {
                quote! {}
            };
            let s_arg = if needs_stack { quote! { , &mut stack } } else { quote! {} };
            quote! { #callee(kinds, &mut pos #f_arg #s_arg, tape) }
        }
    };

    let (take_stack, put_stack) = if needs_stack {
        (
            quote! {
                let mut stack = __WIR_STACK.with(|s| s.take());
                stack.clear();
                if stack.capacity() < 64 {
                    stack.reserve(64);
                }
            },
            quote! {
                if stack.capacity() <= 4096 {
                    __WIR_STACK.with(|s| s.set(stack));
                }
            },
        )
    } else {
        (quote! {}, quote! {})
    };

    quote! {
        #(#fns)*

        #[allow(dead_code)]
        fn __wir_parse_kinds(
            kinds: &[u8],
            tape: &mut ::std::vec::Vec<#runtime::tape::Reduction>,
        ) -> ::core::result::Result<(), #runtime::lr::ParseError<char, &'static str>> {
            let mut pos = 0usize;
            #take_stack
            let ok = #call_start;
            #put_stack
            if ok && pos == kinds.len() {
                ::core::result::Result::Ok(())
            } else {
                ::core::result::Result::Err(__parso_error(kinds, pos))
            }
        }
    }
}
