//! A value as deep as the default lets one be, on a small thread.

/// Read, written, formatted, compared, cloned and dropped on a thread of
/// `stack` bytes; whether it held. A stack it overflows aborts the test.
fn holds(depth: usize, stack: usize) -> bool {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let mut doc = vec![5u8, 0, 0, 0, 0];
            for _ in 1..depth {
                let len = (4 + 3 + doc.len() + 1) as u32;
                doc = [&len.to_le_bytes()[..], &[0x03, b'a', 0], &doc, &[0]].concat();
            }
            let v: parso_bson::Value = parso_bson::read(&doc).unwrap();
            assert_eq!(parso_bson::write(&v).unwrap(), doc);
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
    assert!(holds(<parso_bson::Bson as parso_bson::Format>::LIMITS.depth, 2 << 20));
}
