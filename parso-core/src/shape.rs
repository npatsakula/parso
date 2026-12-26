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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    Run { kind: usize, run: Run },
    Lit { kind: usize, lit: Vec<char> },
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

/// The matcher shape of a token, if it can participate in groups.
pub fn member(kind: usize, re: &Re<char>) -> Option<Member> {
    if let Some(lit) = literal(re) {
        return Some(Member::Lit { kind, lit });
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
        }
    }
    best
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
