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

    let exit = needles_swar_exit(v, &needles, below);
    let expected = bytes.iter().any(|&b| b >= 0x80 || b < below || needles.contains(&b));
    assert_eq!(exit, expected);
}

#[kani::proof]
#[kani::unwind(9)]
fn needles_swar_exit_zero() {
    check_needles_swar_exit::<0>();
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

#[kani::proof]
#[kani::unwind(9)]
fn needles_swar_exit_four() {
    check_needles_swar_exit::<4>();
}

#[kani::proof]
#[kani::unwind(9)]
fn needles_swar_exit_five() {
    check_needles_swar_exit::<5>();
}

#[kani::proof]
#[kani::unwind(9)]
fn needles_swar_exit_six() {
    check_needles_swar_exit::<6>();
}

#[kani::proof]
#[kani::unwind(8)]
fn failed_memo_matches_unmemoized_walk() {
    // Symbolic 3-state automaton (0 = dead, 1 = start, 2 = active) over {0, 1}.
    let t1_0: u16 = kani::any();
    let t1_1: u16 = kani::any();
    let t2_0: u16 = kani::any();
    let t2_1: u16 = kani::any();
    kani::assume(t1_0 <= 2 && t1_1 <= 2 && t2_0 <= 2 && t2_1 <= 2);
    let a1: u16 = kani::any();
    let a2: u16 = kani::any();
    kani::assume(a1 <= 1 && a2 <= 1);
    let input: [u8; 6] = kani::any();
    for b in input {
        kani::assume(b <= 1);
    }

    let step = |s: usize, b: u8| -> usize {
        match (s, b) {
            (1, 0) => t1_0 as usize,
            (1, 1) => t1_1 as usize,
            (2, 0) => t2_0 as usize,
            (2, 1) => t2_1 as usize,
            _ => 0,
        }
    };
    let acc = |s: usize| -> u16 {
        match s {
            1 => a1,
            2 => a2,
            _ => 0,
        }
    };

    // Unmemoized reference walk from `from`.
    let walk_ref = |from: usize| -> Option<(usize, usize)> {
        let mut s = 1usize;
        let mut best = None;
        let mut i = from;
        while i < input.len() {
            s = step(s, input[i]);
            i += 1;
            if s == 0 {
                break;
            }
            let k = acc(s);
            if k != 0 {
                best = Some((k as usize - 1, i));
            }
        }
        best
    };

    // Record dead (state, pos) pairs using the same rule as Failed::learn.
    let mut learned = [[false; 7]; 3];
    let from0: usize = kani::any();
    kani::assume(from0 < input.len());
    if let Some((_, end0)) = walk_ref(from0) {
        let mut s = 1usize;
        let mut i = from0;
        while i < input.len() {
            s = step(s, input[i]);
            i += 1;
            if s == 0 {
                break;
            }
            if i > end0 {
                learned[s][i] = true;
            }
        }
    }

    // Memoized walk from any other offset must yield the exact same match.
    let from1: usize = kani::any();
    kani::assume(from1 < input.len());
    let mut s = 1usize;
    let mut best = None;
    let mut i = from1;
    while i < input.len() {
        s = step(s, input[i]);
        i += 1;
        if best.is_some() && s != 0 && acc(s) == 0 && learned[s][i] {
            break;
        }
        if s == 0 {
            break;
        }
        let k = acc(s);
        if k != 0 {
            best = Some((k as usize - 1, i));
        }
    }
    assert_eq!(best, walk_ref(from1));
}
