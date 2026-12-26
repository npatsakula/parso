use super::*;

#[kani::proof]
#[kani::unwind(5)]
fn mask_has_never_panics_on_arbitrary_bounds() {
    let len: usize = kani::any();
    kani::assume(len <= 4);
    let data: [u64; 4] = kani::any();
    let words: usize = kani::any();
    kani::assume(words >= 1 && words <= 4);
    let _ = mask_has(&data[..len], words, kani::any(), kani::any());
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_bad_mask_shape() {
    let masks = [0u64; 2];
    let nts = [NtPlan {
        kind: NtKind::Rule,
        scc: 0,
        scc_kind: SccKind::Acyclic,
        topo_rank: 0,
        nullable: false,
        needs_follow: false,
        single_prod: None,
        dispatch_start: 0,
        dispatch_len: 0,
        empty_rule: None,
        nullable_rule: None,
    }];
    let rules = [RulePlan {
        lhs: 0,
        rhs_len: 0,
        schedule: ReduceSchedule::Empty,
        bumps_depth: false,
        silent: false,
        ops_start: 0,
        ops_len: 0,
        max_slots: 0,
    }];
    let mask_count: usize = kani::any();
    kani::assume(mask_count != 2 && mask_count <= 4);
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            mask_count,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &[],
            &[],
            &[],
        )
        .is_err()
    );
}
