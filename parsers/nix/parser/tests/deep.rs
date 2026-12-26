//! An expression as deep as the grammar's nesting lets one be, on a
//! small thread.

use parso_test_support::holds;

/// The grammar's nesting, on a thread of 2 MiB, in a debug build too: a
/// test run in one says it holds there. One past it is refused.
#[test]
fn an_expression_at_the_nesting_limit_holds_on_a_small_thread() {
    let n = 511;
    let text = format!("{}1{}", "(".repeat(n), ")".repeat(n));
    // Parsed, formatted, compared, cloned and dropped on the thread.
    assert!(holds(2 << 20, move || {
        let e = parso_nix::parse(&text).unwrap();
        let _ = format!("{e:?}");
        let f = e.clone();
        assert!(e == f);
        drop((e, f));
    }));
    assert!(parso_nix::parse(&format!("{}1{}", "(".repeat(n + 1), ")".repeat(n + 1))).is_err());
}
