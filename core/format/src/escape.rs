//! The escape tier (format-independent mechanism): which bytes a
//! delimited token's body cannot hold raw, and how a writer embeds
//! arbitrary text anyway.
//!
//! The **set** splits in two, by where the knowledge lives:
//!
//! * the **body-exit bytes** are *derived* — `shape::Delimited`'s
//!   needles ARE the body-class complement (the same data the
//!   scanner's SWAR skip watches), and `lexer!` bakes them per token
//!   as `ESCAPE_NEEDLES_<Variant>` — the grammar is never re-spelled
//!   downstream;
//! * the **policy bytes** are the format's own conservatism (json
//!   escapes control bytes `< 0x20` even though its body admits
//!   them) — they stay in the format crate, joined through the
//!   `ceiling` field.
//!
//! The **mappings** (`\n` means newline) are decode semantics no
//! regular language can say, so they live behind [`EscapeMap`] — one
//! table per format, shared by the read and write directions, so the
//! two can never drift (the differentials pin the read side to the
//! token's own automaton; the relex pin pins the write side to the
//! read side).
//!
//! Everything here is mechanism: the SWAR primitives and the
//! run-copying loop are generic over the data, monomorphized per
//! `EscapeSpec<N>` — the const-generic needles unroll to immediates,
//! the same machine code the hand-written forms had (measured).

/// True when any lane's byte is < `n` (the classic SWAR less-than
/// test — lane-wise `b - n` wraps past 0x80). `n = 0` yields 0
/// (`v & !v`).
///
/// **Mask contract (measured, 1.6M lanes): no false negatives,
/// rare false positives** — an incoming cross-lane borrow can set a
/// non-hit lane's flag (~0.04%), but a true hit always survives
/// (for `n ≤ 0x80`, `b − n − borrow ≥ 0x80` holds; `~v` only clears
/// high-bit bytes, which cannot be hits). Every consumer branches
/// to a *slower but exact* path on any set bit, so the contract the
/// pins enforce is **superset**: [`EscapeSpec::chunk_hits`]'s mask
/// must contain every lane [`EscapeSpec::needs`] flags.
#[inline]
pub(crate) fn has_less_than(v: u64, n: u8) -> u64 {
    let n = (n as u64).wrapping_mul(0x0101_0101_0101_0101);
    (v.wrapping_sub(n)) & !v & 0x8080_8080_8080_8080
}

/// The SWAR zero test: which lanes hold exactly `needle`.
#[inline]
pub(crate) fn swar_zero_at(v: u64, needle: u8) -> u64 {
    let n = (needle as u64).wrapping_mul(0x0101_0101_0101_0101);
    (v ^ n).wrapping_sub(0x0101_0101_0101_0101)
        & !(v ^ n)
        & 0x8080_8080_8080_8080
}

/// The escape-decoding side: what each byte that must be escaped
/// becomes. Called only on the cold path — once per *escaped* byte,
/// never on the run-copying hot loop.
pub trait EscapeMap {
    /// The byte's simple two-character form: the char emitted after
    /// the escape mark (`\n`). `None` when the format has no simple
    /// form for `b` ([`EscapeSpec::escape_into`] then calls
    /// [`Self::control`]).
    fn simple(&self, b: u8) -> Option<char>;

    /// The fallback form (json's `\u00XX`; a format with no fallback
    /// may panic or elide — the spec's set should then cover `b`).
    fn control(&self, b: u8, out: &mut String);
}

/// An escape set as data: every byte `< ceiling` plus every needle
/// must be escaped to appear in a delimited body. `needles` is the
/// derived structural part (the body-exit bytes, `[u8; 0]` for
/// DFA-shaped bodies — a lower bound the format extends); `ceiling`
/// is the policy part.
pub struct EscapeSpec<const N: usize> {
    /// Every byte below this escapes (policy; 0 disables).
    pub ceiling: u8,
    /// The derived body-exit bytes.
    pub needles: [u8; N],
}

impl<const N: usize> EscapeSpec<N> {
    /// Constructs a validated `EscapeSpec`: `ceiling` must be `<= 0x80`
    /// and every needle must be ASCII (`< 0x80`).
    pub const fn new(ceiling: u8, needles: [u8; N]) -> Self {
        assert!(ceiling <= 0x80, "EscapeSpec ceiling must be <= 0x80");
        let mut k = 0;
        while k < N {
            assert!(needles[k] < 0x80, "EscapeSpec needles must be ASCII (< 0x80)");
            k += 1;
        }
        Self { ceiling, needles }
    }

    #[inline]
    pub fn needs(&self, b: u8) -> bool {
        b < self.ceiling || self.needles.contains(&b)
    }

    /// The SWAR mask of lanes needing escape in one 8-byte chunk —
    /// the needles are compile-time constants, so this unrolls to the
    /// same immediates a hand-written chain produces.
    #[inline]
    pub(crate) fn chunk_hits(&self, v: u64) -> u64 {
        let mut m = has_less_than(v, self.ceiling);
        let mut k = 0;
        while k < N {
            m |= swar_zero_at(v, self.needles[k]);
            k += 1;
        }
        m
    }

    /// Embeds `s` in `out` through the escaper: whole clean 8-byte
    /// chunks extend the plain run (bodies are most of a document and
    /// almost never need escapes), dirty chunks flush per byte. Byte
    /// boundaries stay char boundaries: flushes happen only at
    /// escape-needing bytes (ASCII by construction) and at the end.
    #[inline]
    pub fn escape_into(
        &self,
        s: &str,
        out: &mut String,
        map: &dyn EscapeMap,
    ) {
        assert!(self.ceiling <= 0x80, "EscapeSpec ceiling must be <= 0x80");
        assert!(self.needles.iter().all(|&b| b < 0x80), "EscapeSpec needles must be ASCII (< 0x80)");
        let b = s.as_bytes();
        let mut run = 0usize;
        let mut i = 0usize;
        while i < b.len() {
            if i + 8 <= b.len()
                && {
                    let v = u64::from_le_bytes(
                        b[i..i + 8].try_into().unwrap(),
                    );
                    self.chunk_hits(v) == 0
                }
            {
                i += 8;
                continue;
            }
            if !self.needs(b[i]) {
                i += 1;
                continue;
            }
            if run < i {
                out.push_str(&s[run..i]);
            }
            run = i + 1;
            match map.simple(b[i]) {
                Some(c) => {
                    out.push('\\');
                    out.push(c);
                }
                None => map.control(b[i], out),
            }
            i += 1;
        }
        if run < b.len() {
            out.push_str(&s[run..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Map;
    impl EscapeMap for Map {
        fn simple(&self, b: u8) -> Option<char> {
            match b {
                b'"' => Some('"'),
                b'\\' => Some('\\'),
                b'\n' => Some('n'),
                _ => None,
            }
        }
        fn control(&self, b: u8, out: &mut String) {
            out.push_str(&format!("\\u{:04x}", b));
        }
    }

    #[test]
    fn chunk_mask_covers_every_needy_lane() {
        // The mask contract is SUPERSET: cross-lane borrows can add
        // false-positive lanes (~0.04%), but a lane `needs` flags
        // must always carry its bit — a miss would let an
        // escape-needing byte slip through a "clean" chunk.
        let specs: [EscapeSpec<2>; 2] = [
            EscapeSpec { ceiling: 0x20, needles: [b'"', b'\\'] },
            EscapeSpec { ceiling: 0, needles: [b'"', b'\n'] },
        ];
        let mut v = 0x0102_7f41_225c_0001u64;
        for _ in 0..100_000 {
            for s in &specs {
                let hits = s.chunk_hits(v);
                for k in 0..8u32 {
                    let b = (v >> (k * 8)) as u8;
                    if s.needs(b) {
                        assert!(
                            hits >> (k * 8) & 0x80 != 0,
                            "false negative at lane {k}, byte \
                             {b:#04x}, v={v:#018x}"
                        );
                    }
                }
            }
            v = v.wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
        }
    }

    #[test]
    #[should_panic(expected = "EscapeSpec ceiling must be <= 0x80")]
    fn escape_into_rejects_ceiling_above_ascii() {
        let spec = EscapeSpec { ceiling: 0x81, needles: [] };
        let mut out = String::new();
        spec.escape_into("hello", &mut out, &Map);
    }

    #[test]
    #[should_panic(expected = "EscapeSpec needles must be ASCII (< 0x80)")]
    fn escape_into_rejects_non_ascii_needle() {
        let spec = EscapeSpec { ceiling: 0, needles: [0x80] };
        let mut out = String::new();
        spec.escape_into("hello", &mut out, &Map);
    }

    #[test]
    fn escaper_agrees_with_a_naive_reference() {
        let spec = EscapeSpec { ceiling: 0x20, needles: [b'"', b'\\'] };
        let mut seeds = [0x2f_u64, 7, 0x225c_0a22_8001_4102, u64::MAX];
        for (k, seed) in seeds.iter_mut().enumerate() {
            let mut s = String::new();
            let mut v = *seed;
            for _ in 0..40 {
                v = v.wrapping_mul(6364136223846793005) + k as u64;
                let b = (v >> 33) as u8;
                s.push(b as char);
            }
            let mut fast = String::new();
            spec.escape_into(&s, &mut fast, &Map);
            // The naive reference walks CHARS (the fast path slices
            // runs at char boundaries — flushes only at ASCII
            // escape-needing bytes and the end).
            let mut naive = String::new();
            for c in s.chars() {
                let b = c as u8;
                if (c as u32) < 0x80 && spec.needs(b) {
                    match Map.simple(b) {
                        Some(e) => {
                            naive.push('\\');
                            naive.push(e);
                        }
                        None => Map.control(b, &mut naive),
                    }
                } else {
                    naive.push(c);
                }
            }
            assert_eq!(fast, naive, "seed {seed}");
        }
    }
}
