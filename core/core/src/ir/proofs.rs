use super::*;

#[kani::proof]
#[kani::unwind(6)]
fn verify_automaton_tables_rejects_bad_sizes_without_panic() {
    let trans_len: usize = kani::any();
    let accept_len: usize = kani::any();
    kani::assume(trans_len <= 4 && accept_len <= 4);

    let trans_arr: [u16; 4] = kani::any();
    let accept_arr: [u16; 4] = kani::any();

    let res = verify_automaton_tables(
        &trans_arr[..trans_len],
        &accept_arr[..accept_len],
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
    );
    // With trans_len <= 4, no valid n >= 1 automaton (which requires trans_len == n * 256 >= 256) can pass.
    assert!(res.is_err());
}

fn check_needles_swar_exit<const N: usize>() {
    let bytes: [u8; 8] = kani::any();
    let v = u64::from_le_bytes(bytes);
    let below: u8 = kani::any();
    kani::assume(below <= 0x80);
    let needles: [u8; N] = kani::any();

    let mut exit = v & HI != 0 || v.wrapping_sub(below as u64 * LO) & !v & HI != 0;
    for needle in &needles {
        let x = v ^ (*needle as u64 * LO);
        exit |= x.wrapping_sub(LO) & !x & HI != 0;
    }

    let expected = bytes.iter().any(|&b| b >= 0x80 || b < below || needles.contains(&b));
    assert_eq!(exit, expected);
}

#[kani::proof]
#[kani::unwind(9)]
fn needles_swar_exit_one() {
    check_needles_swar_exit::<1>();
}

#[kani::proof]
#[kani::unwind(9)]
fn needles_swar_exit_two() {
    check_needles_swar_exit::<2>();
}

#[kani::proof]
#[kani::unwind(9)]
fn needles_swar_exit_three() {
    check_needles_swar_exit::<3>();
}
