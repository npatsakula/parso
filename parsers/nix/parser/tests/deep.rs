//! An expression as deep as the grammar's nesting lets one be, on a
//! small thread.

/// Parsed, formatted, compared, cloned and dropped on a thread of
/// `stack` bytes. A stack it overflows aborts the test.
fn holds(text: String, stack: usize) {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let e = parso_nix::parse(&text).unwrap();
            let _ = format!("{e:?}");
            let f = e.clone();
            assert!(e == f);
            drop((e, f));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The grammar's nesting, on a thread of 2 MiB, in a debug build too: a
/// test run in one says it holds there. One past it is refused.
#[test]
fn an_expression_at_the_nesting_limit_holds_on_a_small_thread() {
    let n = 511;
    holds(format!("{}1{}", "(".repeat(n), ")".repeat(n)), 2 << 20);
    assert!(parso_nix::parse(&format!("{}1{}", "(".repeat(n + 1), ")".repeat(n + 1))).is_err());
}
