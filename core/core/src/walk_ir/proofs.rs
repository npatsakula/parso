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
        subwalk: None,
    }];
    let rules = [RulePlan {
        lhs: 0,
        rhs_start: 0,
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
            &[],
            &[],
            &[],
            &[],
        )
        .is_err()
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_bad_subwalk_rank() {
    let masks = [0u64; 1];
    let caller_rank: u32 = kani::any();
    let callee_rank: u32 = kani::any();
    kani::assume(callee_rank >= caller_rank);
    let nts = [
        NtPlan {
            kind: NtKind::Rule,
            scc: 0,
            scc_kind: SccKind::Acyclic,
            topo_rank: caller_rank,
            nullable: false,
            needs_follow: false,
            single_prod: None,
            dispatch_start: 0,
            dispatch_len: 0,
            empty_rule: None,
            nullable_rule: None,
            subwalk: None,
        },
        NtPlan {
            kind: NtKind::Rule,
            scc: 1,
            scc_kind: SccKind::LrSubwalk,
            topo_rank: callee_rank,
            nullable: false,
            needs_follow: true,
            single_prod: None,
            dispatch_start: 0,
            dispatch_len: 0,
            empty_rule: None,
            nullable_rule: None,
            subwalk: Some(0),
        },
    ];
    let ops = [Op::CallLrSubwalk {
        subwalk: 0,
        follow: FollowRef::Static(0),
        parent_slot: 0,
    }];
    let rules = [
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: true,
            silent: false,
            ops_start: 0,
            ops_len: 1,
            max_slots: 1,
        },
    ];
    let subwalks = [SubwalkMeta {
        entry_nt: 1,
        first_mask: 0,
        accept_mask: 0,
    }];
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            1,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &[],
            &ops,
            &[],
            &[],
            &[],
            &[],
            &subwalks,
        )
        .is_err()
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_bad_leaf_child_rhs() {
    let masks = [0u64; 1];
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
        subwalk: None,
    }];
    let op_col: u32 = kani::any();
    let rhs_col: u32 = kani::any();
    kani::assume(op_col < 3 && rhs_col < 3 && op_col != rhs_col);
    let rule_rhs = [WalkSym::Term(rhs_col)];
    let ops = [Op::LeafChild {
        col: op_col,
        payload: false,
        rule: 1,
        parent_slot: 0,
    }];
    let rules = [
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 1,
            schedule: ReduceSchedule::Eager,
            bumps_depth: true,
            silent: false,
            ops_start: 0,
            ops_len: 1,
            max_slots: 1,
        },
    ];
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            1,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &rule_rhs,
            &ops,
            &[],
            &[],
            &[],
            &[],
            &[],
        )
        .is_err()
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_push_frame_target_mismatch() {
    let masks = [0u64; 1];
    let nts = [
        NtPlan {
            kind: NtKind::Rule,
            scc: 0,
            scc_kind: SccKind::Cyclic,
            topo_rank: 0,
            nullable: false,
            needs_follow: false,
            single_prod: None,
            dispatch_start: 0,
            dispatch_len: 0,
            empty_rule: None,
            nullable_rule: None,
            subwalk: None,
        },
        NtPlan {
            kind: NtKind::Rule,
            scc: 0,
            scc_kind: SccKind::Cyclic,
            topo_rank: 0,
            nullable: false,
            needs_follow: false,
            single_prod: None,
            dispatch_start: 0,
            dispatch_len: 0,
            empty_rule: None,
            nullable_rule: None,
            subwalk: None,
        },
    ];
    let op_target: u32 = kani::any();
    let frame_target: u32 = kani::any();
    let frame_rank: u32 = kani::any();
    kani::assume(op_target < 2 && frame_target < 2);
    kani::assume(op_target != frame_target || frame_rank != 0);
    let ops = [Op::PushFrame {
        frame_id: 0,
        target_nt: op_target,
        follow: FollowRef::Static(0),
    }];
    let rules = [
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: true,
            silent: false,
            ops_start: 0,
            ops_len: 1,
            max_slots: 1,
        },
    ];
    let frames = [FramePlan {
        target_nt: frame_target,
        owner_topo_rank: frame_rank,
        chain_len: 1,
        slots_saved: 1,
        max_slots: 1,
        child_parent_slot: 0,
        resume_ops_start: 0,
        resume_ops_len: 0,
    }];
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            1,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &[],
            &ops,
            &frames,
            &[],
            &[0],
            &[FrameSlot { rule: 1, dot: 0, slot: 0 }],
            &[],
        )
        .is_err()
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_oob_frame_slots() {
    let masks = [0u64; 1];
    let nts = [NtPlan {
        kind: NtKind::Rule,
        scc: 0,
        scc_kind: SccKind::Cyclic,
        topo_rank: 0,
        nullable: false,
        needs_follow: false,
        single_prod: None,
        dispatch_start: 0,
        dispatch_len: 0,
        empty_rule: None,
        nullable_rule: None,
        subwalk: None,
    }];
    let rules = [
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: true,
            silent: false,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
    ];
    let start_idx: u32 = kani::any();
    let chain_len: u16 = kani::any();
    kani::assume(chain_len >= 1 && chain_len <= 4);
    kani::assume((start_idx as usize).saturating_add(chain_len as usize) > 1);
    let frames = [FramePlan {
        target_nt: 0,
        owner_topo_rank: 0,
        chain_len,
        slots_saved: chain_len,
        max_slots: chain_len,
        child_parent_slot: 0,
        resume_ops_start: 0,
        resume_ops_len: 0,
    }];
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            1,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &[],
            &[],
            &frames,
            &[],
            &[start_idx],
            &[FrameSlot { rule: 1, dot: 0, slot: 0 }],
            &[],
        )
        .is_err()
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_push_frame_in_acyclic() {
    let masks = [0u64; 1];
    let nts = [
        NtPlan {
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
            subwalk: None,
        },
        NtPlan {
            kind: NtKind::Rule,
            scc: 0,
            scc_kind: SccKind::Cyclic,
            topo_rank: 0,
            nullable: false,
            needs_follow: false,
            single_prod: None,
            dispatch_start: 0,
            dispatch_len: 0,
            empty_rule: None,
            nullable_rule: None,
            subwalk: None,
        },
    ];
    let ops = [Op::PushFrame {
        frame_id: 0,
        target_nt: 1,
        follow: FollowRef::Static(0),
    }];
    let rules = [
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: true,
            silent: false,
            ops_start: 0,
            ops_len: 1,
            max_slots: 1,
        },
    ];
    let frames = [FramePlan {
        target_nt: 1,
        owner_topo_rank: 0,
        chain_len: 1,
        slots_saved: 1,
        max_slots: 1,
        child_parent_slot: 0,
        resume_ops_start: 0,
        resume_ops_len: 0,
    }];
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            1,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &[],
            &ops,
            &frames,
            &[],
            &[0],
            &[FrameSlot { rule: 1, dot: 0, slot: 0 }],
            &[],
        )
        .is_err()
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_cross_scc_push_frame() {
    let masks = [0u64; 1];
    let scc_a: u32 = kani::any();
    let scc_b: u32 = kani::any();
    kani::assume(scc_a != scc_b);
    let nts = [
        NtPlan {
            kind: NtKind::Rule,
            scc: scc_a,
            scc_kind: SccKind::Cyclic,
            topo_rank: 0,
            nullable: false,
            needs_follow: false,
            single_prod: None,
            dispatch_start: 0,
            dispatch_len: 0,
            empty_rule: None,
            nullable_rule: None,
            subwalk: None,
        },
        NtPlan {
            kind: NtKind::Rule,
            scc: scc_b,
            scc_kind: SccKind::Cyclic,
            topo_rank: 0,
            nullable: false,
            needs_follow: false,
            single_prod: None,
            dispatch_start: 0,
            dispatch_len: 0,
            empty_rule: None,
            nullable_rule: None,
            subwalk: None,
        },
    ];
    let ops = [Op::PushFrame {
        frame_id: 0,
        target_nt: 1,
        follow: FollowRef::Static(0),
    }];
    let rules = [
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: true,
            silent: false,
            ops_start: 0,
            ops_len: 1,
            max_slots: 1,
        },
    ];
    let frames = [FramePlan {
        target_nt: 1,
        owner_topo_rank: 0,
        chain_len: 1,
        slots_saved: 1,
        max_slots: 1,
        child_parent_slot: 0,
        resume_ops_start: 0,
        resume_ops_len: 0,
    }];
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            1,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &[],
            &ops,
            &frames,
            &[],
            &[0],
            &[FrameSlot { rule: 1, dot: 0, slot: 0 }],
            &[],
        )
        .is_err()
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_walk_ir_rejects_slots_saved_exceeding_max_slots() {
    let masks = [0u64; 1];
    let caller_max: u16 = kani::any();
    let saved: u16 = kani::any();
    kani::assume(saved >= 1 && saved <= 4 && caller_max < saved);
    let nts = [NtPlan {
        kind: NtKind::Rule,
        scc: 0,
        scc_kind: SccKind::Cyclic,
        topo_rank: 0,
        nullable: false,
        needs_follow: false,
        single_prod: None,
        dispatch_start: 0,
        dispatch_len: 0,
        empty_rule: None,
        nullable_rule: None,
        subwalk: None,
    }];
    let ops = [Op::PushFrame {
        frame_id: 0,
        target_nt: 0,
        follow: FollowRef::Static(0),
    }];
    let rules = [
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 1,
        },
        RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: true,
            silent: false,
            ops_start: 0,
            ops_len: 1,
            max_slots: caller_max,
        },
    ];
    let frames = [FramePlan {
        target_nt: 0,
        owner_topo_rank: 0,
        chain_len: 1,
        slots_saved: saved,
        max_slots: saved,
        child_parent_slot: 0,
        resume_ops_start: 0,
        resume_ops_len: 0,
    }];
    assert!(
        verify_walk_ir(
            4,
            3,
            1,
            1,
            0,
            &masks,
            &nts,
            &[],
            &rules,
            &[],
            &ops,
            &frames,
            &[],
            &[0],
            &[FrameSlot { rule: 1, dot: 0, slot: 0 }],
            &[],
        )
        .is_err()
    );
}
