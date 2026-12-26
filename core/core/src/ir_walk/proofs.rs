use super::*;

#[kani::proof]
#[kani::unwind(6)]
fn verify_tables_never_panics_on_arbitrary_small_ir() {
    let cell_len: usize = kani::any();
    let goto_len: usize = kani::any();
    let after_len: usize = kani::any();
    let depth_len: usize = kani::any();
    kani::assume(cell_len <= 4 && goto_len <= 4 && after_len <= 4 && depth_len <= 4);

    let cells_arr: [u64; 4] = kani::any();
    let gotos_arr: [u64; 4] = kani::any();
    let after_arr: [u16; 4] = kani::any();
    let depths_arr: [u32; 4] = kani::any();

    let _ = verify_tables(
        &cells_arr[..cell_len],
        &gotos_arr[..goto_len],
        &after_arr[..after_len],
        &depths_arr[..depth_len],
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
    );
}

#[kani::proof]
#[kani::unwind(4)]
fn verify_tables_rejects_immediate_pop_reduce_for_any_depth_certificate() {
    let pop: u64 = kani::any();
    kani::assume(pop >= 1 && pop < LEN as u64);
    let depth0: u32 = kani::any();

    let cells = [(pop << 19) | REDUCE];
    let gotos = [SHIFT];
    let after: [u16; 0] = [];
    let depths = [depth0];

    assert!(verify_tables(&cells, &gotos, &after, &depths, 0, 0, 0, 1, 1, 0).is_err());
}
