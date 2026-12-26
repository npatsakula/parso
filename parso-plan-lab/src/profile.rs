//! What a document looks like, read from its own tokens.

/// Lengths at or above this share the last bucket.
const BUCKETS: usize = 256;

#[derive(Clone)]
pub struct Histogram {
    counts: [u64; BUCKETS],
    pub total: u64,
    pub sum: u64,
    pub max: u32,
}

impl Default for Histogram {
    fn default() -> Self {
        Histogram { counts: [0; BUCKETS], total: 0, sum: 0, max: 0 }
    }
}

impl Histogram {
    pub fn add(&mut self, v: u32) {
        self.counts[(v as usize).min(BUCKETS - 1)] += 1;
        self.total += 1;
        self.sum += v as u64;
        self.max = self.max.max(v);
    }

    pub fn mean(&self) -> f64 {
        if self.total == 0 { 0.0 } else { self.sum as f64 / self.total as f64 }
    }

    /// The smallest bucket holding at least `p` of the values.
    pub fn quantile(&self, p: f64) -> usize {
        let want = (self.total as f64 * p).ceil() as u64;
        let mut seen = 0;
        for (b, c) in self.counts.iter().enumerate() {
            seen += c;
            if seen >= want && seen > 0 {
                return b;
            }
        }
        0
    }
}

/// Per-kind token lengths and the gaps between tokens. A pure function of the
/// token stream, so any tier that produces the tokens produces the profile.
pub struct TokenProfile {
    pub bytes: u64,
    pub tokens: u64,
    pub kinds: Vec<Histogram>,
    pub gaps: Histogram,
}

impl TokenProfile {
    pub fn of(text_len: usize, spans: &[(u32, u32)], kinds: &[u8]) -> TokenProfile {
        assert_eq!(spans.len(), kinds.len());
        let n = kinds.iter().copied().max().map_or(0, |k| k as usize + 1);
        let mut p = TokenProfile {
            bytes: text_len as u64,
            tokens: spans.len() as u64,
            kinds: vec![Histogram::default(); n],
            gaps: Histogram::default(),
        };
        let mut prev = 0;
        for (&(s, e), &k) in spans.iter().zip(kinds) {
            p.kinds[k as usize].add(e - s);
            p.gaps.add(s - prev);
            prev = e;
        }
        p.gaps.add(text_len as u32 - prev);
        p
    }

    pub fn tokens_per_byte(&self) -> f64 {
        self.tokens as f64 / self.bytes.max(1) as f64
    }

    /// One readable block: density, gaps, then each kind that occurs.
    pub fn render(&self) -> String {
        let mut o = format!(
            "{} bytes, {} tokens, {:.3} tokens/byte; gaps: {:.1}% of bytes, p50 {} p90 {} max {}\n",
            self.bytes,
            self.tokens,
            self.tokens_per_byte(),
            100.0 * self.gaps.sum as f64 / self.bytes.max(1) as f64,
            self.gaps.quantile(0.5),
            self.gaps.quantile(0.9),
            self.gaps.max,
        );
        for (k, h) in self.kinds.iter().enumerate() {
            if h.total > 0 {
                o.push_str(&format!(
                    "  kind {k:>2}: {:5.1}% of tokens, length mean {:.1} p50 {} p90 {} max {}\n",
                    100.0 * h.total as f64 / self.tokens.max(1) as f64,
                    h.mean(),
                    h.quantile(0.5),
                    h.quantile(0.9),
                    h.max,
                ));
            }
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_is_a_token_or_a_gap() {
        // "ab  c,d " : tokens ab, c, `,`, d
        let spans = [(0, 2), (4, 5), (5, 6), (6, 7)];
        let kinds = [0, 0, 1, 0];
        let p = TokenProfile::of(8, &spans, &kinds);
        let lengths: u64 = p.kinds.iter().map(|h| h.sum).sum();
        assert_eq!(lengths + p.gaps.sum, p.bytes);
        assert_eq!(p.tokens, 4);
        assert_eq!(p.kinds[0].total, 3);
        assert_eq!(p.kinds[1].max, 1);
        // Gaps before each token plus the trailing one: 0, 2, 0, 0, 1.
        assert_eq!(p.gaps.total, 5);
        assert_eq!(p.gaps.max, 2);
        assert_eq!(p.gaps.quantile(0.5), 0);
    }

    #[test]
    fn long_values_stay_in_range() {
        let p = TokenProfile::of(10_000, &[(0, 10_000)], &[0]);
        assert_eq!(p.kinds[0].max, 10_000);
        assert_eq!(p.kinds[0].quantile(1.0), BUCKETS - 1);
    }

    #[test]
    fn an_empty_document_has_one_gap_and_no_kinds() {
        let p = TokenProfile::of(3, &[], &[]);
        assert!(p.kinds.is_empty());
        assert_eq!(p.gaps.sum, 3);
    }
}
