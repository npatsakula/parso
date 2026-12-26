//! PMU counters per token, per document, per surface. Run with sudo.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn main() {
    use parso_plan_lab::counters::*;
    use parso_plan_lab::{corpora, surfaces, MANIFEST};
    let dir = std::env::args().nth(1).expect("corpora directory");
    prefer_p_core();
    let k = match Kpc::open() {
        Ok(k) => k,
        Err(e) => { eprintln!("{e}"); std::process::exit(1); }
    };
    if !self_test(&k) { println!("SELF TEST FAILED: the rows below may be mislabelled"); }
    println!("{:<44} {:>6} {:>6} {:>5} {:>6} {:>7} {:>7}", "per token", "cycles", "inst", "IPC", "branch", "c.miss", "i.miss");
    for d in corpora(dir.as_ref(), MANIFEST) {
        for s in surfaces(&d.grammar) {
            let Some(n) = (s.count)(&d.text) else { continue };
            let mut runs: Vec<[u64; 8]> = (0..41).map(|_| {
                let a = k.get();
                std::hint::black_box((s.count)(&d.text));
                delta(a, k.get())
            }).collect();
            runs.sort_by_key(|e| e[CY]);
            let e = runs[runs.len() / 2];
            let p = |i: usize| e[i] as f64 / n as f64;
            println!("{:<44} {:6.1} {:6.1} {:5.2} {:6.2} {:7.3} {:7.3}", format!("{} {} {}", d.grammar, d.name, s.name), p(CY), p(IN), p(IN) / p(CY), p(BR), p(CM), p(IM));
        }
    }
    k.close();
}
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() { eprintln!("counters are Apple silicon only"); }
