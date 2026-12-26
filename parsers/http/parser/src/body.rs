//! What follows a head: RFC 9112 §6.3's rules, in its order.

use crate::{Error, ErrorKind, Found, Header, Request, Response, Result};

/// How long the body after a head is, RFC 9112 §6.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    /// None: the message ends with its head.
    Empty,
    /// This many bytes, as `Content-Length` says.
    Length(u64),
    /// The chunked transfer coding: [`Chunked`](crate::Chunked) reads it.
    Chunked,
    /// Whatever comes until the connection closes: a response's alone.
    UntilClose,
    /// No body, and the connection is a tunnel from the head's end: a
    /// 2xx response to `CONNECT` (§6.3, rule 2).
    Tunnel,
}

impl Request<'_> {
    /// How long the body after this head is, RFC 9112 §6.3: chunked
    /// where `Transfer-Encoding`'s last coding is `chunked`, so many bytes
    /// as `Content-Length` says, and none where neither is there.
    ///
    /// Refused: a `Transfer-Encoding` whose last coding is another
    /// (rule 4: the length "cannot be determined reliably"), one of
    /// HTTP/1.0 (§6.1: its framing is faulty), `chunked` twice (§6.1), one
    /// beside a `Content-Length` (rule 3), and a `Content-Length` that
    /// is not one number (rule 5).
    pub fn body_kind(&self) -> Result<BodyKind> {
        match transfer_coding(&self.headers, self.minor)? {
            Some(true) => length_beside(&self.headers, BodyKind::Chunked),
            Some(false) => Err(Error::new(ErrorKind::Syntax {
                expected: "`chunked` as a request's last transfer coding".into(),
                found: Found::Text(String::from_utf8_lossy(last_value(&self.headers, "transfer-encoding")).into_owned()),
                contexts: Vec::new(),
            })
            .in_field("Transfer-Encoding")),
            None => Ok(content_length(&self.headers)?.map_or(BodyKind::Empty, BodyKind::Length)),
        }
    }
}

impl Response<'_> {
    /// How long the body after this head is, RFC 9112 §6.3, `method`
    /// being the request's it answers: none after `HEAD`, a 1xx, a 204
    /// or a 304 (rule 1); a tunnel after a 2xx to `CONNECT` (rule 2);
    /// chunked where `Transfer-Encoding`'s last coding is `chunked`, to
    /// the close where it is another (rule 4); so many bytes as
    /// `Content-Length` says (rule 6); to the close where neither is
    /// there (rule 8).
    ///
    /// Refused: a `Transfer-Encoding` of HTTP/1.0 (§6.1), `chunked`
    /// twice (§6.1), one beside a `Content-Length` (rule 3), and a
    /// `Content-Length` that is not one number (rule 5).
    pub fn body_kind(&self, method: &str) -> Result<BodyKind> {
        let status = self.status;
        if method == "HEAD" || status.is_informational() || status == 204 || status == 304 {
            return Ok(BodyKind::Empty);
        }
        if method == "CONNECT" && status.is_success() {
            return Ok(BodyKind::Tunnel);
        }
        match transfer_coding(&self.headers, self.minor)? {
            Some(true) => length_beside(&self.headers, BodyKind::Chunked),
            Some(false) => length_beside(&self.headers, BodyKind::UntilClose),
            None => Ok(content_length(&self.headers)?.map_or(BodyKind::UntilClose, BodyKind::Length)),
        }
    }
}

/// What `Transfer-Encoding` says, its fields' lists one list: `None`
/// where there is none, whether the last coding is `chunked` else.
fn transfer_coding(headers: &[Header<'_>], minor: u8) -> Result<Option<bool>> {
    if headers.iter().all(|h| !h.name.eq_ignore_ascii_case("transfer-encoding")) {
        return Ok(None);
    }
    let refused = |expected: &'static str, found: &[u8]| {
        Err(Error::new(ErrorKind::Syntax { expected: expected.into(), found: Found::Text(String::from_utf8_lossy(found).into_owned()), contexts: Vec::new() })
            .in_field("Transfer-Encoding"))
    };
    if minor == 0 {
        return refused("no Transfer-Encoding in HTTP/1.0", last_value(headers, "transfer-encoding"));
    }
    let is_tchar = |b: u8| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
    };
    let mut parsed: Vec<(&[u8], bool)> = Vec::new();
    for h in headers.iter().filter(|h| h.name.eq_ignore_ascii_case("transfer-encoding")) {
        let mut i = 0usize;
        let bytes = h.value;
        while i <= bytes.len() {
            let start = i;
            let mut in_quote = false;
            let mut escaped = false;
            while i < bytes.len() {
                let b = bytes[i];
                if in_quote {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_quote = false;
                    }
                } else if b == b'"' {
                    in_quote = true;
                } else if b == b',' {
                    break;
                }
                i += 1;
            }
            if in_quote {
                return refused("a closed quoted transfer parameter", &bytes[start..]);
            }
            let elem = bytes[start..i].trim_ascii();
            if !elem.is_empty() {
                let (name, has_params) = match elem.iter().position(|&b| b == b';') {
                    Some(semi) => {
                        let mut p = &elem[semi + 1..];
                        loop {
                            let mut j = 0usize;
                            let mut pq = false;
                            let mut pesc = false;
                            while j < p.len() {
                                let b = p[j];
                                if pq {
                                    if pesc {
                                        pesc = false;
                                    } else if b == b'\\' {
                                        pesc = true;
                                    } else if b == b'"' {
                                        pq = false;
                                    }
                                } else if b == b'"' {
                                    pq = true;
                                } else if b == b';' {
                                    break;
                                }
                                j += 1;
                            }
                            let param = p[..j].trim_ascii();
                            let Some(eq) = param.iter().position(|&b| b == b'=') else {
                                return refused("a valid transfer parameter", param);
                            };
                            let pkey = param[..eq].trim_ascii();
                            let pval = param[eq + 1..].trim_ascii();
                            if pkey.is_empty() || !pkey.iter().all(|&b| is_tchar(b)) {
                                return refused("a valid transfer parameter name", param);
                            }
                            let valid_val = if pval.len() >= 2 && pval.starts_with(b"\"") && pval.ends_with(b"\"") {
                                let inner = &pval[1..pval.len() - 1];
                                let mut k = 0;
                                let mut ok = true;
                                while k < inner.len() {
                                    if inner[k] == b'\\' {
                                        k += 1;
                                        if k >= inner.len() {
                                            ok = false;
                                            break;
                                        }
                                    } else if inner[k] == b'"' {
                                        ok = false;
                                        break;
                                    }
                                    k += 1;
                                }
                                ok
                            } else {
                                !pval.is_empty() && pval.iter().all(|&b| is_tchar(b))
                            };
                            if !valid_val {
                                return refused("a valid transfer parameter value", param);
                            }
                            if j == p.len() {
                                break;
                            }
                            p = &p[j + 1..];
                        }
                        (elem[..semi].trim_ascii(), true)
                    }
                    None => (elem, false),
                };
                if name.is_empty() || !name.iter().all(|&b| is_tchar(b)) {
                    return refused("a valid transfer coding token", elem);
                }
                parsed.push((name, has_params));
            }
            if i == bytes.len() {
                break;
            }
            i += 1;
        }
    }
    let mut last_chunked = None;
    for (idx, &(coding, has_params)) in parsed.iter().enumerate() {
        let chunked = coding.eq_ignore_ascii_case(b"chunked");
        if chunked && has_params {
            return refused("`chunked` without transfer parameters", coding);
        }
        if chunked && idx + 1 < parsed.len() {
            return refused("`chunked` as the last transfer coding", coding);
        }
        last_chunked = Some(chunked);
    }
    match last_chunked {
        Some(chunked) => Ok(Some(chunked)),
        None => refused("a transfer coding", b""),
    }
}

/// `kind`, where no `Content-Length` stands beside `Transfer-Encoding`:
/// a head read here has none, one put together by hand may.
fn length_beside(headers: &[Header<'_>], kind: BodyKind) -> Result<BodyKind> {
    match headers.iter().any(|h| h.name.eq_ignore_ascii_case("content-length")) {
        true => Err(Error::new(ErrorKind::Syntax {
            expected: "the body's length said once".into(),
            found: "Content-Length and Transfer-Encoding both".into(),
            contexts: Vec::new(),
        })),
        false => Ok(kind),
    }
}

/// What `Content-Length` says: one number, said once or as a list of
/// the same (RFC 9110 §8.6), or `None` where it is not there.
pub(crate) fn content_length(headers: &[Header<'_>]) -> Result<Option<u64>> {
    let mut length = None;
    for value in headers.iter().filter(|h| h.name.eq_ignore_ascii_case("content-length")).flat_map(|h| h.value.split(|&b| b == b',')) {
        let digits = value.trim_ascii();
        let n = (!digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
            .then(|| digits.iter().try_fold(0u64, |n, &d| n.checked_mul(10)?.checked_add((d - b'0') as u64)))
            .flatten();
        match (n, length) {
            (Some(n), None) => length = Some(n),
            (Some(n), Some(before)) if n == before => {}
            _ => {
                return Err(Error::new(ErrorKind::Syntax {
                    expected: "one length of digits".into(),
                    found: Found::Text(String::from_utf8_lossy(digits).into_owned()),
                    contexts: Vec::new(),
                })
                .in_field("Content-Length"));
            }
        }
    }
    Ok(length)
}

fn last_value<'i>(headers: &[Header<'i>], name: &str) -> &'i [u8] {
    headers.iter().rev().find(|h| h.name.eq_ignore_ascii_case(name)).map_or(&b""[..], |h| h.value)
}
