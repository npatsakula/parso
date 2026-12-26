//! Base64 of RFC 4648 §4, padded: what PEM and Extended JSON write bytes
//! as.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Each byte's six bits, or `0xFF` for a byte no character of
/// [`ALPHABET`] is.
const SIXES: [u8; 256] = {
    let mut t = [0xFF; 256];
    let mut i = 0;
    while i < 64 {
        t[ALPHABET[i] as usize] = i as u8;
        i += 1;
    }
    t
};

/// `bytes` as base64, padded with `=` to a multiple of four.
pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for k in 0..4 {
            out.push(if k <= chunk.len() { ALPHABET[(n >> (18 - 6 * k) & 0x3F) as usize] as char } else { '=' });
        }
    }
    out
}

/// The bytes `text` says, or `None`: a multiple of four characters of
/// the alphabet, up to two `=` at the end, and the bits under them zero,
/// so that one text is one value.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let b = text.as_bytes();
    if b.len() % 4 != 0 {
        return None;
    }
    let pad = b.iter().rev().take_while(|&&c| c == b'=').count();
    if pad > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (q, quad) in b.chunks(4).enumerate() {
        let last = q + 1 == b.len() / 4;
        let mut n = 0u32;
        for (k, &c) in quad.iter().enumerate() {
            let six = match c {
                b'=' if last && k >= 4 - pad => 0,
                _ => match SIXES[c as usize] {
                    0xFF => return None,
                    six => six,
                },
            };
            n |= u32::from(six) << (18 - 6 * k);
        }
        let keep = if last { 3 - pad } else { 3 };
        if last && n & ((1 << (8 * (3 - keep))) - 1) != 0 {
            return None;
        }
        out.extend_from_slice(&n.to_be_bytes()[1..1 + keep]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_go_and_come_back() {
        for n in 0..40u8 {
            let bytes: Vec<u8> = (0..n).map(|i| i.wrapping_mul(97)).collect();
            assert_eq!(decode(&encode(&bytes)).as_deref(), Some(&bytes[..]));
        }
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        // Not a multiple of four, a character not of it, `=` inside, and
        // bits under the padding that are not zero.
        for bad in ["Zm9", "Zm9v!A==", "Zm=v", "Zm9vYh==", "Zg==="] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }
}
