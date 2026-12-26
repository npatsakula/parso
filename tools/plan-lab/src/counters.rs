//! PMU counters for the calling thread, through the private kperf framework:
//! user mode only, Apple silicon, needs root. `self_test` runs branches of known
//! predictability, so a wrong event mapping shows up as UNEXPECTED rather than
//! as a plausible table. Event numbers are from
//! `/usr/share/kpep/cpu_100000c_2_17d5b93a.plist` (M4); check them before
//! trusting this on another chip.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod imp {
use std::arch::asm;
use std::ffi::{c_void, CString};
unsafe extern "C" { fn pthread_set_qos_class_self_np(q: u32, rel: i32) -> i32; }
/// Ask for a performance core.
pub fn prefer_p_core() { unsafe { pthread_set_qos_class_self_np(0x21, 0); } }
struct Xorshift(u64);
impl Xorshift { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
const EVENTS: [(&str, u64); 6] = [("branch", 33), ("miss", 34), ("cond_miss", 2245), ("ind_miss", 2246), ("cond", 2196), ("indir", 2195)];
const USER: u64 = 0x20000;
const CLASSES: u32 = 3; // fixed | configurable
pub struct Kpc {
    force: extern "C" fn(i32) -> i32,
    counting: extern "C" fn(u32) -> i32,
    thread: extern "C" fn(u32) -> i32,
    read: extern "C" fn(u32, u32, *mut u64) -> i32,
    n: u32,
}
impl Kpc {
    pub fn open() -> Result<Kpc, String> {
        unsafe {
            let p = CString::new("/System/Library/PrivateFrameworks/kperf.framework/kperf").unwrap();
            let h = libc::dlopen(p.as_ptr(), libc::RTLD_LAZY);
            if h.is_null() { return Err("kperf did not load".into()); }
            let sym = |n: &str| -> *mut c_void { let c = CString::new(n).unwrap(); let s = libc::dlsym(h, c.as_ptr()); assert!(!s.is_null(), "{n}"); s };
            let force: extern "C" fn(i32) -> i32 = std::mem::transmute(sym("kpc_force_all_ctrs_set"));
            let set_config: extern "C" fn(u32, *const u64) -> i32 = std::mem::transmute(sym("kpc_set_config"));
            let counting: extern "C" fn(u32) -> i32 = std::mem::transmute(sym("kpc_set_counting"));
            let thread: extern "C" fn(u32) -> i32 = std::mem::transmute(sym("kpc_set_thread_counting"));
            let read: extern "C" fn(u32, u32, *mut u64) -> i32 = std::mem::transmute(sym("kpc_get_thread_counters"));
            let cfg_count: extern "C" fn(u32) -> u32 = std::mem::transmute(sym("kpc_get_config_count"));
            let ctr_count: extern "C" fn(u32) -> u32 = std::mem::transmute(sym("kpc_get_counter_count"));
            if force(1) != 0 { return Err("kpc_force_all_ctrs_set failed: run this with sudo".into()); }
            let (c, n) = (cfg_count(CLASSES), ctr_count(CLASSES));
            eprintln!("config registers {c}, counters {n}");
            let mut cfg = vec![0u64; c.max(EVENTS.len() as u32) as usize];
            for (i, (_, e)) in EVENTS.iter().enumerate() { cfg[i] = e | USER; }
            let k = Kpc { force, counting, thread, read, n };
            if set_config(CLASSES, cfg.as_ptr()) != 0 { k.close(); return Err("kpc_set_config failed".into()); }
            if counting(CLASSES) != 0 || thread(CLASSES) != 0 { k.close(); return Err("enabling counting failed".into()); }
            Ok(k)
        }
    }
    pub fn get(&self) -> [u64; 8] {
        let mut v = vec![0u64; self.n as usize];
        assert_eq!((self.read)(0, self.n, v.as_mut_ptr()), 0);
        let mut o = [0; 8];
        o[..8].copy_from_slice(&v[..8]);
        o
    }
    pub fn close(&self) { (self.thread)(0); (self.counting)(0); (self.force)(0); }
}
/// `rusage_info_v6` of `<sys/resource.h>`: what `libc` has, and after it the
/// fields that say how much of the work was a performance core's.
#[repr(C)]
struct RusageV6 {
    v4: libc::rusage_info_v4,
    flags: u64,
    user_ptime: u64,
    system_ptime: u64,
    pinstructions: u64,
    pcycles: u64,
    rest: [u64; 16],
}

/// What this process has retired, by the kernel's own account of it, no root:
/// instructions, the cycles they took, and of each the part a performance core
/// did. What else the machine is doing doesn't move the instructions. It moves
/// the cycles by where the work is put: an efficiency core takes up to twice
/// the cycles for the same instructions, and not by the same factor for every
/// kind of code, so cycles are compared only between runs that were a
/// performance core's throughout.
pub fn retired() -> [u64; 4] {
    unsafe {
        let mut info: RusageV6 = std::mem::zeroed();
        let got = libc::proc_pid_rusage(libc::getpid(), 6, (&raw mut info).cast());
        assert_eq!(got, 0, "proc_pid_rusage");
        [info.v4.ri_instructions, info.v4.ri_cycles, info.pinstructions, info.pcycles]
    }
}
pub fn delta(a: [u64; 8], b: [u64; 8]) -> [u64; 8] { let mut o = [0; 8]; for i in 0..8 { o[i] = b[i].wrapping_sub(a[i]); } o }
// slots: 0 cycles, 1 instructions, then EVENTS in order
pub const CY: usize = 0; pub const IN: usize = 1; pub const BR: usize = 2; pub const MISS: usize = 3; pub const CM: usize = 4; pub const IM: usize = 5; pub const COND: usize = 6; pub const IND: usize = 7;
#[inline(never)]
fn cond_loop(d: &[u8]) -> u64 {
    let mut x = 0u64;
    for &b in d {
        unsafe { asm!("tbz {b:w}, #0, 2f", "add {x}, {x}, #1", "2:", b = in(reg) b as u32, x = inout(reg) x, options(nomem, nostack)); }
    }
    x
}
#[inline(never)] fn f0(x: u64) -> u64 { x.wrapping_add(1) }
#[inline(never)] fn f1(x: u64) -> u64 { x.wrapping_mul(3) }
#[inline(never)] fn f2(x: u64) -> u64 { x ^ 5 }
#[inline(never)] fn f3(x: u64) -> u64 { x.rotate_left(1) }
#[inline(never)]
fn ind_loop(d: &[u8]) -> u64 {
    let t: [fn(u64) -> u64; 4] = std::hint::black_box([f0, f1, f2, f3]);
    let mut x = 0u64;
    for &b in d { x = t[(b & 3) as usize](x); }
    x
}
pub fn self_test(k: &Kpc) -> bool {
    const N: usize = 4_000_000;
    let mut r = Xorshift(0x1234_5678_9ABC_DEF1);
    let rnd: Vec<u8> = (0..N).map(|_| r.next() as u8).collect();
    let zero = vec![0u8; N];
    let mut ok = true;
    let mut one = |name: &str, d: &[u8], f: fn(&[u8]) -> u64, chk: &dyn Fn(&[f64; 8]) -> bool| -> [f64; 8] {
        std::hint::black_box(f(d));
        let a = k.get();
        std::hint::black_box(f(d));
        let e = delta(a, k.get());
        let p: [f64; 8] = std::array::from_fn(|i| e[i] as f64 / N as f64);
        let pass = chk(&p);
        ok &= pass;
        println!("selftest {name:<14} cyc {:6.2} inst {:6.2} br {:5.2} cond {:5.2} ind {:5.2} miss {:6.3} cond_miss {:6.3} ind_miss {:6.3}  {}", p[CY], p[IN], p[BR], p[COND], p[IND], p[MISS], p[CM], p[IM], if pass { "ok" } else { "UNEXPECTED" });
        p
    };
    let cz = one("cond zeros", &zero, cond_loop, &|p| p[COND] > 1.5 && p[CM] < 0.02 && p[IM] < 0.01);
    let cr = one("cond random", &rnd, cond_loop, &|p| p[COND] > 1.5 && p[CM] > 0.4 && p[CM] < 0.6 && p[IM] < 0.01);
    let iz = one("indirect zeros", &zero, ind_loop, &|p| p[IND] > 0.9 && p[IM] < 0.02);
    let ir = one("indirect random", &rnd, ind_loop, &|p| p[IND] > 0.9 && p[IM] > 0.5 && p[IM] < 0.9);
    println!("penalty: conditional {:.1} cycles per miss, indirect {:.1}", (cr[CY] - cz[CY]) / (cr[MISS] - cz[MISS]), (ir[CY] - iz[CY]) / (ir[MISS] - iz[MISS]));
    ok
}
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
mod imp {
    pub const CY: usize = 0;
    pub const IN: usize = 1;
    pub const BR: usize = 2;
    pub const MISS: usize = 3;
    pub const CM: usize = 4;
    pub const IM: usize = 5;
    pub const COND: usize = 6;
    pub const IND: usize = 7;

    pub fn prefer_p_core() {}
    pub fn retired() -> [u64; 4] { [0; 4] }
    pub fn delta(a: [u64; 8], b: [u64; 8]) -> [u64; 8] {
        std::array::from_fn(|i| b[i].wrapping_sub(a[i]))
    }

    pub struct Kpc;
    impl Kpc {
        pub fn open() -> Result<Kpc, String> {
            Err("kpc counters require Apple Silicon macOS".into())
        }
        pub fn get(&self) -> [u64; 8] { [0; 8] }
        pub fn close(&self) {}
    }

    pub fn self_test(_k: &Kpc) -> bool { false }
}

pub use imp::*;
