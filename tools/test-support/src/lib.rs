//! What the crates' tests, benches and the lab share: the proptest case
//! count, the generators' source of choices, sources that give a few
//! bytes or one a read, and the runners that hold a deep value to a small
//! thread's stack. Per format, behind a feature of the format's name,
//! what a read refuses bytes with and the reference lexer an emitted
//! scanner is held to: [`cbor`], [`msgpack`], [`bson`], [`protobuf`],
//! [`der`].

#![forbid(unsafe_code)]

#[cfg(feature = "bson")]
pub mod bson;
#[cfg(feature = "cbor")]
pub mod cbor;
#[cfg(feature = "der")]
pub mod der;
#[cfg(feature = "msgpack")]
pub mod msgpack;
#[cfg(feature = "protobuf")]
pub mod protobuf;

/// `PROPTEST_CASES`, or `default`: how many cases a proptest runs.
pub fn cases_or(default: u32) -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `PROPTEST_CASES`, or 4096.
pub fn cases() -> u32 {
    cases_or(4096)
}

/// The generators' source of choices: xorshift64, seeded as `Rng(seed)`.
pub struct Rng(pub u64);

impl Rng {
    /// The next value.
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// One of `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// The same, of a `usize`.
    pub fn below_usize(&mut self, n: usize) -> usize {
        self.below(n as u64) as usize
    }

    /// `n` decimal digits, pushed onto `out`.
    pub fn digits(&mut self, out: &mut String, n: u64) {
        for _ in 0..n {
            out.push(char::from(b'0' + self.below(10) as u8));
        }
    }

    /// `n` lower-case letters, pushed onto `out`.
    pub fn letters(&mut self, out: &mut String, n: u64) {
        for _ in 0..n {
            out.push(char::from(b'a' + self.below(26) as u8));
        }
    }
}

/// A source that gives at most `most` bytes a read.
pub struct Pieces<'a> {
    pub bytes: &'a [u8],
    pub most: usize,
}

impl std::io::Read for Pieces<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.bytes.len().min(self.most).min(out.len());
        out[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}

/// A source that gives a byte a read.
pub struct Trickle<'a>(pub &'a [u8]);

impl std::io::Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.len().min(1).min(buf.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

/// `run` on a thread of `stack` bytes: whether it held. A panic inside is
/// `false`; a stack it overflows aborts the test.
pub fn holds(stack: usize, run: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new().stack_size(stack).spawn(run).unwrap().join().is_ok()
}

/// `run` on a thread of 1 MiB; a panic inside is the test's own.
pub fn small(run: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(1 << 20).spawn(run).unwrap().join().unwrap();
}
