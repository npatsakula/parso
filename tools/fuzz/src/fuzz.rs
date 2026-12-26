//! The mutation and the loop: inputs from a corpus changed a few bytes
//! at a time, a tenth of them random, each read under `catch_unwind`.
//! With `FUZZ_LOG` set each input is written to `fuzz-last.bin` before it
//! is run, for the one that hangs.
use std::panic;
use std::time::{Duration, Instant};

pub struct Rng(u64);
impl Rng {
    pub fn next(&mut self) -> u64 { let mut x = self.0; x ^= x << 13; x ^= x >> 7; x ^= x << 17; self.0 = x; x }
    pub fn below(&mut self, n: usize) -> usize { if n == 0 { 0 } else { (self.next() % n as u64) as usize } }
}

const INTERESTING: &[u8] = &[0, 1, 0x7f, 0x80, 0xff, 0xfe, 0x40, 0x20, 0x1f, 0x3f, b'"', b'\\', b'[', b']', b'{', b'}', b'<', b'>', b'&', b'#', b';', b'=', b'.', b'\n', b'\r', b'e', b'-', b'+', b'0', b'9', 0xc0, 0xdd, 0x9f, 0xbf, 0x5f, 0x7b, 0xc6];

fn mutate(r: &mut Rng, corpus: &[Vec<u8>], dict: &[&[u8]]) -> Vec<u8> {
    let mut v = corpus[r.below(corpus.len())].clone();
    let k = 1 + r.below(8);
    for _ in 0..k {
        match r.below(10) {
            0 if !v.is_empty() => { let i = r.below(v.len()); v[i] ^= 1 << r.below(8) }
            1 if !v.is_empty() => { let i = r.below(v.len()); v[i] = INTERESTING[r.below(INTERESTING.len())] }
            2 => { let i = r.below(v.len() + 1); v.insert(i, INTERESTING[r.below(INTERESTING.len())]) }
            3 if !v.is_empty() => { let i = r.below(v.len()); v.remove(i); }
            4 if !v.is_empty() => { let a = r.below(v.len()); let b = (a + r.below(16)).min(v.len()); let s: Vec<u8> = v[a..b].to_vec(); let i = r.below(v.len() + 1); v.splice(i..i, s); }
            5 => { let o = &corpus[r.below(corpus.len())]; if !o.is_empty() { let a = r.below(o.len()); let b = (a + r.below(64)).min(o.len()); let i = r.below(v.len() + 1); v.splice(i..i, o[a..b].iter().cloned()); } }
            6 if !dict.is_empty() => { let d = dict[r.below(dict.len())]; let i = r.below(v.len() + 1); v.splice(i..i, d.iter().cloned()); }
            7 if !v.is_empty() => { let i = r.below(v.len()); v.truncate(i) }
            8 if v.len() > 4 => { let i = r.below(v.len() - 3); let w = [0xffu8, 0xff, 0xff, 0x7f]; v[i..i + 4].copy_from_slice(&w[..4]) }
            _ => { let n = r.below(32); for _ in 0..n { v.push(r.next() as u8) } }
        }
    }
    if v.len() > 4096 { v.truncate(4096) }
    v
}

pub fn fuzz(target: &str, secs: u64, seed: u64, f: &dyn Fn(&[u8]), corpus: Vec<Vec<u8>>, dict: &[&[u8]]) -> (String, u64) {
    struct HookGuard(Option<Box<dyn Fn(&panic::PanicHookInfo<'_>) + Sync + Send + 'static>>);
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Some(prev) = self.0.take() {
                panic::set_hook(prev);
            }
        }
    }
    let _guard = HookGuard(Some(panic::take_hook()));
    panic::set_hook(Box::new(|_| {}));
    let log = std::env::var("FUZZ_LOG").is_ok();
    let mut r = Rng(seed | 1);
    let end = Instant::now() + Duration::from_secs(secs);
    let (mut runs, mut panics) = (0u64, 0u64);
    let mut slow = (Duration::ZERO, 0usize);
    let mut seen: Vec<String> = Vec::new();
    while Instant::now() < end {
        let input = if r.below(10) == 0 { let n = r.below(256); (0..n).map(|_| r.next() as u8).collect() } else { mutate(&mut r, &corpus, dict) };
        if log { std::fs::write("fuzz-last.bin", &input).unwrap(); }
        let t = Instant::now();
        let res = panic::catch_unwind(panic::AssertUnwindSafe(|| f(&input)));
        let dt = t.elapsed();
        if dt > slow.0 { slow = (dt, input.len()) }
        runs += 1;
        if let Err(e) = res {
            panics += 1;
            let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            if !seen.iter().any(|m| *m == msg) {
                let hex: String = input.iter().take(80).map(|b| format!("{b:02x}")).collect();
                println!("PANIC {target}: {msg}\n  input({}) {hex}", input.len());
                std::fs::write(format!("panic-{target}-{}.bin", seen.len()), &input).ok();
                seen.push(msg);
            }
        }
    }
    (format!("{target}: {runs} runs, {panics} panics ({} distinct), slowest {:?} on {} bytes", seen.len(), slow.0, slow.1), panics)
}
