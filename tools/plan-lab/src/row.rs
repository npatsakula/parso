//! The row a lab binary prints: one stage of one document, timed `passes`
//! times.
use crate::counters;
use std::time::Instant;

/// Times `f` over `passes` on `size` bytes and prints the row: instructions
/// a byte, the least of the passes; cycles a byte, the least of the passes a
/// performance core did all of (`0.999` of its instructions on one), or an
/// efficiency core's, marked `E`, where none did; then MB/s by the least
/// time. `LAB_ONLY=doc/stage` narrows the run to that row alone, to hold one
/// stage under a profiler.
pub fn row(doc: &str, stage: &str, size: usize, passes: usize, mut f: impl FnMut()) {
    if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
        return;
    }
    let runs: Vec<([u64; 4], f64)> = (0..passes)
        .map(|_| {
            let (before, t0) = (counters::retired(), Instant::now());
            f();
            let (seconds, after) = (t0.elapsed().as_secs_f64(), counters::retired());
            (std::array::from_fn(|i| after[i] - before[i]), seconds)
        })
        .collect();
    let a_byte = |n: u64| n as f64 / size as f64;
    let instructions = a_byte(runs.iter().map(|(r, _)| r[0]).min().expect("a run"));
    let on_p = runs.iter().filter(|(r, _)| r[0] > 0 && r[2] as f64 >= 0.999 * r[0] as f64).map(|(r, _)| r[1]).min();
    let cycles = match on_p {
        Some(cycles) => format!("{:8.2}  ", a_byte(cycles)),
        None => {
            let min_c = runs.iter().map(|(r, _)| r[1]).min().expect("a run");
            if min_c == 0 {
                format!("{:8.2}  ", 0.0)
            } else {
                format!("{:8.2} E", a_byte(min_c))
            }
        }
    };
    let fastest = runs.iter().map(|(_, s)| *s).fold(f64::INFINITY, f64::min);
    println!("{doc:<20} {stage:<12} {instructions:8.2} {cycles} {:8.0}", size as f64 / fastest / 1e6);
}
