//! A value as deep as the default lets one be, on a small thread.

/// Read, written, formatted, compared, cloned and dropped on a thread of
/// `stack` bytes; whether it held. A stack it overflows aborts the test.
fn holds(depth: usize, stack: usize) -> bool {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let doc = format!("a = {}1{}", "[".repeat(depth - 1), "]".repeat(depth - 1));
            let d = parso_toml::Document::parse(&doc).unwrap();
            let v: parso_toml::Value = d.get("a").unwrap();
            let _ = parso_toml::write(&std::collections::BTreeMap::from([("a", v.clone())])).unwrap();
            let _ = format!("{v:?}");
            let w = v.clone();
            assert!(v == w);
            drop((v, w));
        })
        .unwrap()
        .join()
        .is_ok()
}

/// The default's depth on a thread of 2 MiB, in a debug build too: a
/// test run in one says the default holds there.
#[test]
fn a_value_at_the_default_depth_holds_on_a_small_thread() {
    assert!(holds(parso_toml::Limits::DEFAULT.depth, 2 << 20));
}
