use super::*;

#[kani::proof]
fn word_at_reads_exactly_eight_bytes() {
    let bytes: [u8; 8] = kani::any();
    assert_eq!(word_at(&bytes, 0), bytes);
}

#[kani::proof]
fn has_zero_is_exact_for_every_word() {
    let v: u64 = kani::any();
    assert_eq!(has_zero(v), v.to_le_bytes().contains(&0));
}

fn check_member_marks<const N: usize>() {
    let v: u64 = kani::any();
    let members: [u8; N] = kani::any();
    let marks = member_marks(v, &members);
    let bytes = v.to_le_bytes();

    assert_eq!(marks & !HIGH, 0);
    for lane in 0..8 {
        let high = 1u64 << (lane * 8 + 7);
        assert_eq!(marks & high != 0, members.contains(&bytes[lane]));
    }
}

macro_rules! member_marks_proofs {
    ($($name:ident: $n:expr),+ $(,)?) => {$(
        #[kani::proof]
        #[kani::unwind(9)]
        fn $name() {
            check_member_marks::<$n>();
        }
    )+};
}

member_marks_proofs! {
    member_marks_empty: 0,
    member_marks_one: 1,
    member_marks_two: 2,
    member_marks_three: 3,
    member_marks_four: 4,
    member_marks_eight: 8,
}

#[kani::proof]
#[kani::unwind(9)]
fn range_flags_find_the_first_exit_for_every_word() {
    let bytes: [u8; 8] = kani::any();
    let w = u64::from_le_bytes(bytes);
    let lo: u8 = kani::any();
    let hi: u8 = kani::any();
    kani::assume(lo <= hi && hi < 0x80);

    let below = ONES * lo as u64;
    let above = ONES * (0x7F - hi) as u64;
    let flags = (w | w.wrapping_sub(below) | w.wrapping_add(above)) & HIGH;

    if flags == 0 {
        for byte in bytes {
            assert!(lo <= byte && byte <= hi);
        }
    } else {
        let first = (flags.trailing_zeros() / 8) as usize;
        assert!(first < 8);
        assert!(bytes[first] < lo || bytes[first] > hi);
        for lane in 0..first {
            assert!(lo <= bytes[lane] && bytes[lane] <= hi);
        }
    }
}


fn check_span_head<const HEAD: usize>() {
    let bytes: [u8; 16] = kani::any();
    let class: [bool; 256] = kani::any();
    let from: usize = kani::any();
    kani::assume(from <= bytes.len());

    let got = span_head::<HEAD>(&bytes, from, &class);
    let mut i = from;
    let mut stopped = false;
    for _ in 0..HEAD {
        if !(i < bytes.len() && class[bytes[i] as usize]) {
            stopped = true;
            break;
        }
        i += 1;
    }
    assert_eq!(got, (i, stopped));
}

#[kani::proof]
#[kani::unwind(258)]
fn span_head_zero() {
    check_span_head::<0>();
}

#[kani::proof]
#[kani::unwind(258)]
fn span_head_four() {
    check_span_head::<4>();
}

fn check_span_flags<const N: usize>() {
    let bytes: [u8; 8] = kani::any();
    let holes: [u8; N] = kani::any();
    let w = u64::from_le_bytes(bytes);
    let lo: u8 = kani::any();
    let hi: u8 = kani::any();
    kani::assume(lo <= hi && hi < 0x80);
    let flags = span_flags(w, lo, hi, &holes);

    if flags == 0 {
        for byte in bytes {
            assert!(lo <= byte && byte <= hi);
            assert!(!holes.contains(&byte));
        }
    } else {
        let first = (flags.trailing_zeros() / 8) as usize;
        assert!(first < 8);
        assert!(bytes[first] < lo || bytes[first] > hi || holes.contains(&bytes[first]));
        for lane in 0..first {
            assert!(lo <= bytes[lane] && bytes[lane] <= hi);
            assert!(!holes.contains(&bytes[lane]));
        }
    }
}

macro_rules! span_flags_proofs {
    ($($name:ident: $n:expr),+ $(,)?) => {$(
        #[kani::proof]
        #[kani::unwind(9)]
        fn $name() {
            check_span_flags::<$n>();
        }
    )+};
}

span_flags_proofs! {
    span_flags_empty: 0,
    span_flags_one: 1,
    span_flags_two: 2,
    span_flags_three: 3,
    span_flags_four: 4,
    span_flags_five: 5,
    span_flags_six: 6,
    span_flags_seven: 7,
    span_flags_eight: 8,
}
