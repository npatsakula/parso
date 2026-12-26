//! Token-shape analysis and shared-first-byte group planning.
//!
//! Two consumers: the runtime byte lexer fast-paths groups through a
//! generic scanner over this data, and the `lexer!` macro emits the
//! same algorithm as code. The correctness argument is identical:
//! a byte's group contains every token that can start there (an
//! over-approximation, so a group may only ever run matchers that
//! fail), each contender's longest match is computed exactly, and
//! pairwise disjointness (lexer check 2) makes the longest match
//! unique — so the group maximum *is* the global maximal munch.

use crate::re::Re;

/// A run matcher: `C+` (or `[A][B]*` with `A ⊆ B`), optionally minus
/// exact excluded strings (`ident − keywords`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// ASCII characters of the class, sorted.
    pub class: Vec<char>,
    /// Subtracted literals; the scan walks back through them.
    pub excluded: Vec<Vec<char>>,
}

impl Run {
    /// The class as a byte table: one lookup per byte, no linear scan.
    pub fn table(&self) -> [bool; 256] {
        let mut t = [false; 256];
        for &c in &self.class {
            t[c as u8 as usize] = true;
        }
        t
    }
}

/// An escape sequence kind inside a delimited token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Escape {
    /// `esc₀` followed by one char from a fixed set (`\"`, `\n`, …).
    Simple(Vec<char>),
    /// `esc₀` + marker + exactly `count` chars from a digit set
    /// (`\uXXXX`).
    Hex {
        marker: char,
        digits: Vec<char>,
        count: usize,
    },
}

/// The delimited-body shape: `open · (body | escapes)* · close` —
/// strings and string-like comments across most languages. The body is
/// exactly "everything except the needle bytes", so scanning is a
/// chunk-skip over the body with rare needle events; `needles` holds
/// every ASCII byte the body excludes: `close₀` verifies the close,
/// `esc₀` dispatches escapes, and any other needle fails the token
/// (falling back to the tables, which are always right).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delimited {
    pub open: Vec<char>,
    pub close: Vec<char>,
    pub escapes: Option<(char, Vec<Escape>)>,
    /// The ASCII needle bytes, sorted: body = everything else.
    pub needles: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    Run { kind: usize, run: Run },
    Lit { kind: usize, lit: Vec<char> },
    Delimited { kind: usize, d: Delimited },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Byte → group index + 1, or 0 for the table fallback.
    pub dispatch: Vec<u8>,
    pub groups: Vec<Group>,
}

/// ASCII first-byte table of an expression. Over-approximates wherever
/// exactness is expensive (`Complement` ⇒ all bytes, `Inter` ⇒
/// intersection) — over-approximation only adds failing matchers to a
/// group, which is safe; it never removes one.
pub fn first_ascii(re: &Re<char>) -> [bool; 128] {
    let mut t = [false; 128];
    fn rec(re: &Re<char>, t: &mut [bool; 128]) {
        match re {
            Re::Empty | Re::Eps => {}
            Re::Sym(c) => {
                if (*c as u32) < 128 {
                    t[*c as u32 as usize] = true;
                }
            }
            Re::Any => *t = [true; 128],
            Re::Set(chars) => {
                for &c in chars {
                    if (c as u32) < 128 {
                        t[c as u32 as usize] = true;
                    }
                }
            }
            Re::SetNot(chars) => {
                for b in 0..128 {
                    let c = char::from_u32(b as u32).expect("ascii");
                    t[b] = !chars.contains(&c);
                }
            }
            Re::Concat(parts) => {
                for p in parts {
                    rec(p, t);
                    if !p.nullable() {
                        break;
                    }
                }
            }
            Re::Union(parts) => {
                for p in parts {
                    rec(p, t);
                }
            }
            Re::Inter(parts) => {
                // first(a ∩ b) ⊆ first(a) ∩ first(b).
                let mut acc = [true; 128];
                for p in parts {
                    let mut sub = [false; 128];
                    rec(p, &mut sub);
                    for b in 0..128 {
                        acc[b] &= sub[b];
                    }
                }
                for b in 0..128 {
                    t[b] |= acc[b];
                }
            }
            Re::Complement(_) => *t = [true; 128],
            Re::Star(inner) => rec(inner, t),
        }
    }
    rec(re, &mut t);
    t
}

/// The single-character ASCII class of an expression, if it is one.
fn char_class(re: &Re<char>) -> Option<Vec<char>> {
    match re {
        Re::Sym(c) if (*c as u32) < 128 => Some(vec![*c]),
        Re::Set(chars) if chars.iter().all(|c| (*c as u32) < 128) => {
            Some(chars.iter().copied().collect())
        }
        Re::Union(parts) => {
            let mut out = Vec::new();
            for p in parts {
                out.extend(char_class(p)?);
            }
            Some(out)
        }
        _ => None,
    }
}

/// A fixed literal, if the expression is one.
fn literal(re: &Re<char>) -> Option<Vec<char>> {
    match re {
        Re::Sym(c) => Some(vec![*c]),
        Re::Concat(parts) => {
            let mut out = Vec::new();
            for p in parts {
                match p {
                    Re::Sym(c) => out.push(*c),
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// A run shape without exclusions, if the expression is one.
fn run_raw(re: &Re<char>) -> Option<Vec<char>> {
    let Re::Concat(parts) = re else {
        return None;
    };
    if parts.len() == 2
        && let Re::Star(tail) = &parts[1]
        && let (Some(head), Some(rest)) = (char_class(&parts[0]), char_class(tail))
        && head.iter().all(|c| rest.contains(c))
    {
        Some(rest)
    } else {
        None
    }
}

/// The run shape with exclusions, if the expression is one: an
/// intersection whose members are one run and any number of
/// complemented literals (the canonical form of `a − "let" − "in"`).
fn run(re: &Re<char>) -> Option<Run> {
    let Re::Inter(parts) = re else {
        return run_raw(re).map(|class| Run {
            class,
            excluded: Vec::new(),
        });
    };
    let mut base = None;
    let mut excluded = Vec::new();
    for p in parts {
        if let Some(class) = run_raw(p)
            && base.is_none()
        {
            base = Some(class);
            continue;
        }
        if let Re::Complement(inner) = p
            && let Some(lit) = literal(inner)
        {
            excluded.push(lit);
            continue;
        }
        return None;
    }
    excluded.sort_unstable();
    base.map(|class| Run { class, excluded })
}

/// Recognizes `open · (body | escapes)* · close`.
fn delimited(re: &Re<char>) -> Option<Delimited> {
    let Re::Concat(parts) = re else {
        return None;
    };
    if parts.len() != 3 {
        return None;
    }
    let open = literal(&parts[0])?;
    let close = literal(&parts[2])?;
    let Re::Star(inner) = &parts[1] else {
        return None;
    };
    // Inner: a union of [body, escapes…] or a lone body.
    let members: Vec<&Re<char>> = match inner.as_ref() {
        Re::Union(set) => set.iter().collect(),
        other => vec![other],
    };
    let mut body: Option<Vec<char>> = None; // the excluded set
    let mut escapes: Vec<(char, &Re<char>)> = Vec::new();
    for m in members {
        match m {
            Re::SetNot(excluded) if body.is_none() => {
                body = Some(excluded.iter().copied().collect())
            }
            Re::Concat(esc) => {
                let Re::Sym(first) = esc.first()? else {
                    return None;
                };
                escapes.push((*first, m));
            }
            _ => return None,
        }
    }
    let excluded = body?;
    // All excluded chars must be ASCII (byte-level needles) and few
    // enough for the SWAR chunk test.
    if excluded.is_empty()
        || excluded.len() > 4
        || excluded.iter().any(|c| (*c as u32) >= 128)
    {
        return None;
    }
    if (close[0] as u32) >= 128 || !excluded.contains(&close[0]) {
        return None;
    }
    let mut needles: Vec<u8> = excluded.iter().map(|c| *c as u32 as u8).collect();
    needles.sort_unstable();
    needles.dedup();

    // Classify escapes: all share one start char; each is either
    // Simple (one char from a set) or Hex (marker + n uniform digit
    // sets).
    let mut simple: Vec<char> = Vec::new();
    let mut hex: Option<(char, Vec<char>, usize)> = None;
    let mut esc0: Option<char> = None;
    for (e, re) in &escapes {
        match esc0 {
            None => esc0 = Some(*e),
            Some(prev) if prev != *e => return None,
            Some(_) => {}
        }
        let Re::Concat(esc) = re else {
            unreachable!("classified above");
        };
        let rest = &esc[1..];
        // Simple: [Sym(c)] or [Set(chars)].
        if rest.len() == 1 {
            match &rest[0] {
                Re::Sym(c) if (*c as u32) < 128 => {
                    simple.push(*c);
                    continue;
                }
                Re::Set(chars) if chars.iter().all(|c| (*c as u32) < 128) => {
                    simple.extend(chars.iter().copied());
                    continue;
                }
                _ => return None,
            }
        }
        // Hex: [Sym(marker), Set(digits) × count].
        if let Re::Sym(marker) = &rest[0]
            && rest.len() >= 2
            && let Re::Set(digits) = &rest[1]
            && (2..rest.len()).all(|i| matches!(&rest[i], Re::Set(d) if d == digits))
            && hex.replace((
                *marker,
                digits.iter().copied().collect(),
                rest.len() - 1,
            ))
            .is_none()
        {
            continue;
        }
        return None;
    }
    let escapes = esc0.map(|e| {
        let mut kinds = Vec::new();
        if !simple.is_empty() {
            kinds.push(Escape::Simple(simple.clone()));
        }
        if let Some((marker, digits, count)) = hex {
            kinds.push(Escape::Hex {
                marker,
                digits,
                count,
            });
        }
        (e, kinds)
    });
    // The hex marker must be disjoint from the simple set (dispatch on
    // the byte after esc₀ would be ambiguous).
    if let Some((_, kinds)) = &escapes {
        let simple = kinds.iter().find_map(|k| match k {
            Escape::Simple(f) => Some(f),
            _ => None,
        });
        let hexk = kinds.iter().find_map(|k| match k {
            Escape::Hex { marker, .. } => Some(*marker),
            _ => None,
        });
        if let (Some(f), Some(m)) = (simple, hexk)
            && f.contains(&m)
        {
            return None;
        }
    }
    Some(Delimited {
        open,
        close,
        escapes,
        needles,
    })
}

/// The matcher shape of a token, if it can participate in groups.
pub fn member(kind: usize, re: &Re<char>) -> Option<Member> {
    if let Some(lit) = literal(re) {
        return Some(Member::Lit { kind, lit });
    }
    if let Some(d) = delimited(re) {
        return Some(Member::Delimited { kind, d });
    }
    run(re).map(|run| Member::Run { kind, run })
}

/// Plans groups over the token regexes: a byte dispatches to a group
/// when every token that can start there has a Run or Literal matcher.
pub fn plan(regexes: &[Re<char>]) -> Plan {
    let firsts: Vec<[bool; 128]> = regexes.iter().map(first_ascii).collect();
    let members: Vec<Option<Member>> = regexes
        .iter()
        .enumerate()
        .map(|(kind, re)| member(kind, re))
        .collect();
    let mut dispatch = vec![0u8; 256];
    let mut groups: Vec<Group> = Vec::new();
    for b in 0..128u32 {
        let owners: Vec<usize> = (0..regexes.len())
            .filter(|&k| firsts[k][b as usize])
            .collect();
        if owners.is_empty() {
            continue;
        }
        let Some(group_members) = owners
            .iter()
            .map(|&k| members[k].clone())
            .collect::<Option<Vec<_>>>()
        else {
            continue; // some owner has an unrepresentable shape
        };
        // Bytes with identical memberships share one group.
        let idx = match groups.iter().position(|g| g.members == group_members) {
            Some(i) => i,
            None => {
                groups.push(Group {
                    members: group_members,
                });
                groups.len() - 1
            }
        };
        dispatch[b as usize] = (idx + 1) as u8;
    }
    Plan { dispatch, groups }
}

/// The group scan: each contender's longest match, then the maximum.
/// Returns `None` when no member matches (the caller falls back to the
/// tables, which are always right).
pub fn scan(group: &Group, bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    let consider = |kind: usize, len: usize, best: &mut Option<(usize, usize)>| {
        if len > 0 && best.is_none_or(|(_, l)| len > l) {
            *best = Some((kind, len));
        }
    };
    for m in &group.members {
        match m {
            Member::Run { kind, run } => {
                // Longest run, then walk back through exclusions: the
                // language is C+ minus exact strings, so the longest
                // valid prefix steps down while it equals an exclusion.
                let table = run.table();
                let mut i = start;
                while i < bytes.len() && table[bytes[i] as usize] {
                    i += 1;
                }
                let mut len = i - start;
                'walk: while len > 0 {
                    for e in &run.excluded {
                        if e.len() == len && chars_eq_bytes(e, &bytes[start..start + len]) {
                            len -= 1;
                            continue 'walk;
                        }
                    }
                    break;
                }
                consider(*kind, len, &mut best);
            }
            Member::Lit { kind, lit } => {
                let len = lit.len();
                if bytes.len() - start >= len && chars_eq_bytes(lit, &bytes[start..start + len]) {
                    consider(*kind, len, &mut best);
                }
            }
            Member::Delimited { kind, d } => {
                if let Some(len) = scan_delimited(d, bytes, start) {
                    consider(*kind, len, &mut best);
                }
            }
        }
    }
    best
}

/// The delimited scan — reference semantics for the emitted code.
/// Chunk-skips the body, handles escapes greedily, verifies the close.
/// May fail where a shorter match exists (no backtracking); never
/// returns a span the regex would not match. Callers fall back to the
/// tables on `None`.
pub fn scan_delimited(d: &Delimited, bytes: &[u8], start: usize) -> Option<usize> {
    let open = ascii_bytes(&d.open)?;
    if bytes.len() - start < open.len() || &bytes[start..start + open.len()] != &open {
        return None;
    }
    let close = ascii_bytes(&d.close)?;
    let mut i = start + open.len();
    loop {
        // Body: everything that is not a needle.
        while i < bytes.len() && !d.needles.contains(&bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            return None; // unterminated
        }
        let needle = bytes[i];
        // Escapes first: greedy, and they extend the match past what an
        // early close would give.
        if let Some((esc0, kinds)) = &d.escapes
            && needle == (*esc0 as u32 as u8)
        {
            let mut handled = false;
            for kind in kinds {
                match kind {
                    Escape::Simple(follows) => {
                        if i + 1 < bytes.len()
                            && follows.contains(&char::from_u32(bytes[i + 1] as u32)?)
                        {
                            i += 2;
                            handled = true;
                            break;
                        }
                    }
                    Escape::Hex {
                        marker,
                        digits,
                        count,
                    } => {
                        let m = *marker as u32 as u8;
                        let n = *count;
                        if i + 2 + n <= bytes.len()
                            && bytes[i + 1] == m
                            && (0..n).all(|k| {
                                digits.contains(
                                    &char::from_u32(bytes[i + 2 + k] as u32)
                                        .expect("ascii-only digit sets"),
                                )
                            })
                        {
                            i += 2 + n;
                            handled = true;
                            break;
                        }
                    }
                }
            }
            if handled {
                continue;
            }
            // A locally-failed escape is not fatal: when esc₀ == close₀
            // the same byte may still close the token (SQL `''`); the
            // close verify below decides. Escapes are a greedy
            // preference, never an exclusion.
        }
        // Close verify.
        if needle == (d.close[0] as u32 as u8)
            && i + close.len() <= bytes.len()
            && &bytes[i..i + close.len()] == &close
        {
            return Some(i + close.len() - start);
        }
        // A needle that is neither escape start nor close start.
        return None;
    }
}

fn ascii_bytes(chars: &[char]) -> Option<Vec<u8>> {
    // Only ASCII literals are supported by the byte-level scan;
    // recognition already requires this.
    chars
        .iter()
        .map(|c| ((*c as u32) < 128).then_some(*c as u32 as u8))
        .collect()
}

fn chars_eq_bytes(chars: &[char], bytes: &[u8]) -> bool {
    // Group literals may contain non-ASCII; compare by UTF-8 bytes.
    let mut buf = [0u8; 4];
    chars.len() == bytes.len()
        && chars
            .iter()
            .zip(bytes)
            .all(|(c, b)| c.encode_utf8(&mut buf).as_bytes() == [*b])
}

#[cfg(test)]
mod tests {
    use super::Plan;

    fn group_at(p: &Plan, b: u8) -> &Group {
        &p.groups[p.dispatch[b as usize] as usize - 1]
    }

    use super::*;

    fn s(x: &str) -> Re<char> {
        Re::string(x.chars())
    }

    fn ident_like() -> Re<char> {
        let letters = Re::set('a'..='l');
        let run = letters.clone().plus();
        run.inter(s("le").complement()).inter(s("lee").complement())
    }

    #[allow(dead_code)]
    fn s_lit(x: &str) -> Vec<char> {
        x.chars().collect()
    }

    #[test]
    fn scan_walks_back_through_exclusions() {
        let regexes = vec![ident_like(), s("lee")];
        let p = plan(&regexes);
        let g = group_at(&p, b'l');
        assert_eq!(g.members.len(), 2, "'l' starts both tokens");

        // "le": run 2 equals excluded "le" → 1; the literal needs 3.
        assert_eq!(scan(g, b"le", 0), Some((0, 1)));
        // "lee": run 3 walks 3 → "lee" excluded → 2 → "le" excluded
        // → 1; the literal "lee" takes it with 3.
        assert_eq!(scan(g, b"lee", 0), Some((1, 3)));
        // "leef": run 4, no exclusion at 4 → ident wins with 4.
        assert_eq!(scan(g, b"leef", 0), Some((0, 4)));
        // "lel": run 3, no exclusion → 3.
        assert_eq!(scan(g, b"lel", 0), Some((0, 3)));
        // "l": run 1, no exclusion → 1.
        assert_eq!(scan(g, b"l ", 0), Some((0, 1)));
    }

    fn json_string() -> Re<char> {
        let body = Re::not_set(['"', '\\']);
        let simple = Re::sym('\\').concat(Re::set(['"', '\\', '/', 'b', 'f', 'n', 'r', 't']));
        let hex = Re::set(('0'..='9').chain('a'..='f').chain('A'..='F'));
        let uni = Re::sym('\\')
            .concat(Re::sym('u'))
            .concat(hex.clone())
            .concat(hex.clone())
            .concat(hex.clone())
            .concat(hex);
        Re::sym('"')
            .concat(body.union(simple).union(uni).star())
            .concat(Re::sym('"'))
    }

    #[test]
    fn delimited_recognition() {
        let d = delimited(&json_string()).expect("recognized");
        assert_eq!(d.open, vec!['"']);
        assert_eq!(d.close, vec!['"']);
        assert_eq!(d.needles, vec![b'"', b'\\']);
        let (esc0, kinds) = d.escapes.as_ref().expect("escapes");
        assert_eq!(*esc0, '\\');
        assert_eq!(kinds.len(), 2);
    }

    #[test]
    fn delimited_scan_reference() {
        let d = delimited(&json_string()).unwrap();
        let scan = |s: &str| scan_delimited(&d, s.as_bytes(), 0);
        assert_eq!(scan(r#""""#), Some(2));
        assert_eq!(scan(r#""abc""#), Some(5));
        assert_eq!(scan("\"é中😀\""), Some("\"é中😀\"".len()));
        assert_eq!(scan(r#""a\nb""#), Some(6));
        assert_eq!(scan(r#""a\u0041b""#), Some(10));
        assert_eq!(scan(r#""😀""#), Some(6));
        assert_eq!(scan(r#""abc"#), None);
        assert_eq!(scan(r#""a\qb""#), None);
        assert_eq!(scan(r#""\u004""#), None);
        assert_eq!(scan(r#""\u00g4""#), None);
        assert_eq!(scan(r#""abc\"#), None);
        assert_eq!(scan(r#""a\"#), None);
    }

    #[test]
    fn delimited_sql_doubled_quote() {
        let body = Re::not_set(['\'']);
        let esc = Re::sym('\'').concat(Re::sym('\''));
        let re = Re::sym('\'')
            .concat(body.union(esc).star())
            .concat(Re::sym('\''));
        let d = delimited(&re).expect("recognized");
        assert_eq!(d.needles, vec![b'\'']);
        let scan = |s: &str| scan_delimited(&d, s.as_bytes(), 0);
        assert_eq!(scan("''"), Some(2));
        assert_eq!(scan("'ab'"), Some(4));
        assert_eq!(scan("'a''b'"), Some(6));
        assert_eq!(scan("'a''"), None);
    }

    #[test]
    fn delimited_without_escapes() {
        let re = Re::sym('"')
            .concat(Re::not_set(['"', '\\']).star())
            .concat(Re::sym('"'));
        let d = delimited(&re).expect("recognized");
        assert_eq!(d.escapes, None);
        assert_eq!(d.needles, vec![b'"', b'\\']);
        let scan = |s: &str| scan_delimited(&d, s.as_bytes(), 0);
        assert_eq!(scan(r#""ab""#), Some(4));
        assert_eq!(scan(r#""a\b""#), None);
    }

    #[test]
    fn unique_bytes_dispatch_to_single_groups() {
        let regexes = vec![Re::set('0'..='9').plus(), s("=="), s("=")];
        let p = plan(&regexes);
        // '=' shared by "==" and "="; '0'..'9' unique to the run.
        let eq = group_at(&p, b'=');
        assert_eq!(eq.members.len(), 2);
        let digits = group_at(&p, b'5');
        assert_eq!(digits.members.len(), 1);

        let g = eq;
        assert_eq!(scan(g, b"==", 0), Some((1, 2)));
        assert_eq!(scan(g, b"=", 0), Some((2, 1)));
        assert_eq!(scan(g, b"=>", 0), Some((2, 1)));
    }
}
