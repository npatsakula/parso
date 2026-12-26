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

use crate::lex::LexError;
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

/// The staged-runs shape — numbers and number-like tokens: a sequence
/// of stages, each a class run, an optional sign character, a
/// first-digit rule (`0 | [1-9]\d*`), or an optional trial stage with
/// all-or-nothing commit (`(\.\d+)?`, `([eE][+-]?\d+)?`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub stages: Vec<Stage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// An optional single character (`-?`).
    OptChar(Vec<char>),
    /// A required greedy run of a class (≥ 1).
    Run(Vec<char>),
    /// First-digit rule: `lit | head·rest*` with head ⊆ rest and
    /// lit ∉ head — the JSON leading-zero shape.
    FirstDigit {
        lit: char,
        head: Vec<char>,
        rest: Vec<char>,
    },
    /// An optional trial stage: all-or-nothing sequence — a required
    /// part that fails aborts the stage leaving its bytes unconsumed.
    OptSeq(Vec<SeqPart>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeqPart {
    /// A required single character (a prefix like `.` or `[eE]`).
    Char(Vec<char>),
    /// An optional single character (an exponent sign).
    OptChar(Vec<char>),
    /// A greedy run; `min1` aborts the stage when it would be empty.
    Run { class: Vec<char>, min1: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    Run { kind: usize, run: Run },
    Lit { kind: usize, lit: Vec<char> },
    Delimited { kind: usize, d: Delimited },
    Staged { kind: usize, staged: Staged },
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

/// Recognizes the staged shape over the canonical `Re`: a `Concat` of
/// stage-shaped parts, every class ASCII.
/// Kept for a future smarter emission (see ); unit-tested.
#[allow(dead_code)]
fn staged(re: &Re<char>) -> Option<Staged> {
    let Re::Concat(parts) = re else {
        return None;
    };
    let mut stages: Vec<Stage> = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        // `C+` flattened by the concat constructor into a class
        // directly followed by a `Star` of a superset (the same
        // coalescing `seq_parts` does inside trial stages).
        if matches!(parts[i], Re::Sym(_) | Re::Set(_))
            && let Some(Re::Star(tail)) = parts.get(i + 1)
            && let (Some(head), Some(rest)) =
                (char_class(&parts[i]), char_class(tail))
            && head.iter().all(|c| rest.contains(c))
        {
            stages.push(Stage::Run(rest));
            i += 2;
            continue;
        }
        stages.push(stage_of(&parts[i])?);
        i += 1;
    }
    if stages.is_empty() {
        return None;
    }
    // Every class must be ASCII (byte-level scanning).
    for stage in &stages {
        let classes: Vec<&Vec<char>> = match stage {
            Stage::OptChar(cs) | Stage::Run(cs) => vec![cs],
            Stage::FirstDigit { head, rest, .. } => vec![head, rest],
            Stage::OptSeq(parts) => parts
                .iter()
                .map(|p| match p {
                    SeqPart::Char(cs) | SeqPart::OptChar(cs) => cs,
                    SeqPart::Run { class, .. } => class,
                })
                .collect(),
        };
        if classes
            .iter()
            .any(|cs| cs.is_empty() || cs.iter().any(|c| (*c as u32) >= 128))
        {
            return None;
        }
    }
    Some(Staged { stages })
}

#[allow(dead_code)]
fn stage_of(re: &Re<char>) -> Option<Stage> {
    match re {
        // Optional trial stage: Union({Eps, Concat(parts)}) — must be
        // matched before the optional-char arm, which would otherwise
        // reject (a Concat is not a Sym) and swallow the alternative.
        Re::Union(set)
            if set.len() == 2
                && matches!(set.first(), Some(Re::Eps))
                && matches!(set.last(), Some(Re::Concat(_))) =>
        {
            let Re::Concat(parts) = set.last().expect("len == 2") else {
                unreachable!()
            };
            let parts = seq_parts(parts)?;
            Some(Stage::OptSeq(parts))
        }
        // An optional char class: Eps plus any number of Sym/Set
        // members (`-?` is two, `('+'|'-')?` three — the constructor
        // keeps symbol unions unmerged).
        Re::Union(set) if matches!(set.first(), Some(Re::Eps)) => {
            let cs = set
                .iter()
                .skip(1)
                .map(|r| match r {
                    Re::Sym(c) => Some(vec![*c]),
                    Re::Set(members) => {
                        Some(members.iter().copied().collect::<Vec<char>>())
                    }
                    _ => None,
                })
                .collect::<Option<Vec<Vec<char>>>>()?;
            let flat = cs.concat();
            (!flat.is_empty()).then_some(Stage::OptChar(flat))
        }
        // A bare class run.
        Re::Sym(c) => Some(Stage::Run(vec![*c])),
        Re::Set(cs) => Some(Stage::Run(cs.iter().copied().collect())),
        // `C+` — canonicalized to Concat([A, Star(B)]) with A ⊆ B.
        Re::Concat(parts) if parts.len() == 2 => {
            let (Re::Star(tail), head) = (&parts[1], &parts[0]) else {
                return None;
            };
            let head = char_class(head)?;
            let rest = char_class(tail)?;
            if head.iter().all(|c| rest.contains(c)) {
                Some(Stage::Run(rest))
            } else {
                None
            }
        }
        // First-digit rule: Union({Sym(lit), Concat([head, Star(rest)])}).
        Re::Union(set) if set.len() == 2 => {
            let (a, b) = (set.first().expect("len == 2"), set.last().expect("len == 2"));
            let (Re::Sym(lit), Re::Concat(parts)) = (a, b) else {
                return None;
            };
            if parts.len() != 2 {
                return None;
            }
            let Re::Star(tail) = &parts[1] else {
                return None;
            };
            let head = char_class(&parts[0])?;
            let rest = char_class(tail)?;
            if head.iter().all(|c| rest.contains(c)) && !head.contains(lit) {
                Some(Stage::FirstDigit {
                    lit: *lit,
                    head,
                    rest,
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Parts of an optional trial stage over a flattened Concat: a class
/// immediately followed by a `Star` of a superset coalesces into a
/// required run (`Set(d) Star(Set(d))` → `\d+`).
#[allow(dead_code)]
fn seq_parts(parts: &[Re<char>]) -> Option<Vec<SeqPart>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        match &parts[i] {
            Re::Sym(c) => {
                if let Some(Re::Star(tail)) = parts.get(i + 1)
                    && let (Some(head), Some(rest)) = (char_class(&parts[i]), char_class(tail))
                    && head.iter().all(|ch| rest.contains(ch))
                {
                    out.push(SeqPart::Run {
                        class: rest,
                        min1: true,
                    });
                    i += 2;
                } else {
                    out.push(SeqPart::Char(vec![*c]));
                    i += 1;
                }
            }
            Re::Set(cs) => {
                if let Some(Re::Star(tail)) = parts.get(i + 1)
                    && let (Some(head), Some(rest)) = (char_class(&parts[i]), char_class(tail))
                    && head.iter().all(|ch| rest.contains(ch))
                {
                    out.push(SeqPart::Run {
                        class: rest,
                        min1: true,
                    });
                    i += 2;
                } else {
                    out.push(SeqPart::Char(cs.iter().copied().collect()));
                    i += 1;
                }
            }
            Re::Union(set) if matches!(set.first(), Some(Re::Eps)) => {
                // Optional char class: Eps plus any number of Sym/Set
                // members (`('+'|'-')?` stays a three-member union).
                let cs = set
                    .iter()
                    .skip(1)
                    .map(|r| match r {
                        Re::Sym(c) => Some(vec![*c]),
                        Re::Set(members) => {
                            Some(members.iter().copied().collect::<Vec<char>>())
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<Vec<char>>>>()?;
                out.push(SeqPart::OptChar(cs.concat()));
                i += 1;
            }
            Re::Union(set) => {
                // A required char class the constructor kept as a
                // symbol union: `('e' | 'E')`.
                let cs = set
                    .iter()
                    .map(|r| match r {
                        Re::Sym(c) => Some(vec![*c]),
                        Re::Set(members) => {
                            Some(members.iter().copied().collect::<Vec<char>>())
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<Vec<char>>>>()?;
                out.push(SeqPart::Char(cs.concat()));
                i += 1;
            }
            Re::Star(tail) => {
                let rest = char_class(tail)?;
                out.push(SeqPart::Run {
                    class: rest,
                    min1: false,
                });
                i += 1;
            }
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The matcher shape of a token, if it can participate in groups.
///
/// Staged (number-shaped) tokens are deliberately **not** planned into
/// groups: measured on a number-heavy document the emitted stage code
/// ran at 508 MiB/s against 640 for the merged automaton — the
/// automaton's compact per-byte walk beats the branchy trial-and-commit
/// structure on the short runs numbers are made of. The recognition
/// ([`staged`]) and reference scan ([`scan_staged`]) stay published for
/// a smarter future emission.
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

/// The structural grammar descriptor — simdjson's stage-1
/// architecture, one validating pass over the document producing
/// `(start, end)` pairs, one per token, eight bytes each, kinds
/// derivable from first bytes. Valid only when every token reduces to
/// one of the four member shapes and their first-byte sets are
/// pairwise disjoint (the strict dispatch of data grammars — JSON,
/// TOML-ish, S-expr; operator-munch grammars like `==` vs `=`
/// deliberately keep the group/automaton path). `structural_plan`
/// refuses everything else, and the `lexer!` macro emits the scan only
/// when the compile-time check passes.
#[derive(Debug, Clone)]
pub struct Structural {
    /// Whitespace table (ASCII), skipped between tokens — one lookup
    /// per byte; a `contains` over the byte list compiled to memchr
    /// calls and measured 7% of the typed parse.
    pub ws: Box<[bool; 256]>,
    /// Byte → arm index + 1; 0 means the byte starts no token.
    pub dispatch: [u8; 256],
    /// One arm per token, indexed by token kind.
    pub arms: Vec<Arm>,
}

/// The extent scanner for one token shape — the shape data compiled to
/// byte tables: class tests are one lookup, not a linear `contains`
/// (the reference scanners' `contains` measured 8× slower per number).
#[derive(Debug, Clone)]
pub enum Arm {
    /// A fixed literal (punctuation or keyword), as bytes.
    Lit(Vec<u8>),
    /// A class run `C+` minus exclusions, table baked in.
    Run {
        table: Box<[bool; 256]>,
        excluded: Vec<Vec<u8>>,
    },
    /// Open/body/escapes/close, compiled.
    Delimited(CDelimited),
    /// Staged maximal munch (numbers), classes compiled.
    Staged(Vec<CStage>),
}

/// A compiled staged arm.
#[derive(Debug, Clone)]
pub enum CStage {
    OptChar(Box<[bool; 256]>),
    Run(Box<[bool; 256]>),
    /// First-digit rule: the literal byte or head·rest*.
    FirstDigit {
        lit: u8,
        head: Box<[bool; 256]>,
        rest: Box<[bool; 256]>,
    },
    OptSeq(Vec<CPart>),
}

#[derive(Debug, Clone)]
pub enum CPart {
    Char(Box<[bool; 256]>),
    OptChar(Box<[bool; 256]>),
    Run {
        table: Box<[bool; 256]>,
        min1: bool,
    },
}

/// A compiled delimited arm: the body loop tests one table per byte
/// (`scan_delimited`'s `needles.contains` compiled), escapes carry
/// their own tables.
#[derive(Debug, Clone)]
pub struct CDelimited {
    open: Vec<u8>,
    close: Vec<u8>,
    /// The escape marker byte, when the token has escapes.
    esc0: Option<u8>,
    escapes: Vec<CEscape>,
    /// True on the ASCII bytes that exit the body loop.
    needle: Box<[bool; 256]>,
}

#[derive(Debug, Clone)]
pub enum CEscape {
    Simple(Box<[bool; 256]>),
    Hex {
        marker: u8,
        digits: Box<[bool; 256]>,
        count: usize,
    },
}

fn cdelim(d: &Delimited) -> Option<CDelimited> {
    let mut needle = Box::new([false; 256]);
    for &n in &d.needles {
        needle[n as usize] = true;
    }
    let (esc0, escapes) = match &d.escapes {
        None => (None, Vec::new()),
        Some((e0, kinds)) => {
            let mut cs = Vec::with_capacity(kinds.len());
            for k in kinds {
                cs.push(match k {
                    Escape::Simple(f) => {
                        CEscape::Simple(class_table(f)?)
                    }
                    Escape::Hex {
                        marker,
                        digits,
                        count,
                    } => CEscape::Hex {
                        marker: bytes_of(&[*marker])?[0],
                        digits: class_table(digits)?,
                        count: *count,
                    },
                });
            }
            (Some(bytes_of(&[*e0])?[0]), cs)
        }
    };
    Some(CDelimited {
        open: bytes_of(&d.open)?,
        close: bytes_of(&d.close)?,
        esc0,
        escapes,
        needle,
    })
}

/// `scan_delimited` semantics over the compiled tables: chunk-skip the
/// body one table load per byte, escapes greedy, close verified.
fn scan_cdelim(d: &CDelimited, bytes: &[u8], start: usize) -> Option<usize> {
    if !lit_match(bytes, start, &d.open) {
        return None;
    }
    let mut i = start + d.open.len();
    loop {
        while i < bytes.len() && !d.needle[bytes[i] as usize] {
            i += 1;
        }
        if i >= bytes.len() {
            return None; // unterminated
        }
        let n = bytes[i];
        // Escapes first: greedy, and a locally-failed escape is not
        // fatal — when esc₀ == close₀ the same byte may still close
        // the token (SQL `''`); the close verify below decides.
        if d.esc0 == Some(n) {
            let mut handled = false;
            for e in &d.escapes {
                match e {
                    CEscape::Simple(t) => {
                        if i + 1 < bytes.len()
                            && t[bytes[i + 1] as usize]
                        {
                            i += 2;
                            handled = true;
                            break;
                        }
                    }
                    CEscape::Hex {
                        marker,
                        digits,
                        count,
                    } => {
                        let count = *count;
                        if i + 2 + count <= bytes.len()
                            && bytes[i + 1] == *marker
                            && (0..count)
                                .all(|k| digits[bytes[i + 2 + k] as usize])
                        {
                            i += 2 + count;
                            handled = true;
                            break;
                        }
                    }
                }
            }
            if handled {
                continue;
            }
        }
        if lit_match(bytes, i, &d.close) {
            return Some(i + d.close.len() - start);
        }
        return None;
    }
}

fn class_table(cs: &[char]) -> Option<Box<[bool; 256]>> {
    let mut t = Box::new([false; 256]);
    for &c in cs {
        let u = c as u32;
        if u >= 128 {
            return None;
        }
        t[u as usize] = true;
    }
    Some(t)
}

fn bytes_of(chars: &[char]) -> Option<Vec<u8>> {
    chars
        .iter()
        .map(|c| ((*c as u32) < 128).then_some(*c as u32 as u8))
        .collect()
}

fn cstages(st: &Staged) -> Option<Vec<CStage>> {
    st.stages
        .iter()
        .map(|s| match s {
            Stage::OptChar(cs) => Some(CStage::OptChar(class_table(cs)?)),
            Stage::Run(cs) => Some(CStage::Run(class_table(cs)?)),
            Stage::FirstDigit { lit, head, rest } => {
                Some(CStage::FirstDigit {
                    lit: bytes_of(&[*lit])?[0],
                    head: class_table(head)?,
                    rest: class_table(rest)?,
                })
            }
            Stage::OptSeq(parts) => Some(CStage::OptSeq(
                parts
                    .iter()
                    .map(|p| match p {
                        SeqPart::Char(cs) => {
                            Some(CPart::Char(class_table(cs)?))
                        }
                        SeqPart::OptChar(cs) => {
                            Some(CPart::OptChar(class_table(cs)?))
                        }
                        SeqPart::Run { class, min1 } => Some(CPart::Run {
                            table: class_table(class)?,
                            min1: *min1,
                        }),
                    })
                    .collect::<Option<Vec<_>>>()?,
            )),
        })
        .collect()
}

/// Builds the structural descriptor, or `None` when the grammar is not
/// strictly first-byte dispatchable: an unrecognized token shape, a
/// first-byte collision between tokens, non-ASCII shape contents (the
/// scan is byte-level), or more than 254 tokens.
pub fn structural_plan(regexes: &[Re<char>], ws: &[u8]) -> Option<Structural> {
    if regexes.len() > 254 || ws.iter().any(|&b| b >= 0x80) {
        return None;
    }
    let firsts: Vec<[bool; 128]> = regexes.iter().map(first_ascii).collect();
    let mut arms: Vec<Arm> = Vec::with_capacity(regexes.len());
    for re in regexes {
        let arm = if let Some(lit) = literal(re) {
            Arm::Lit(bytes_of(&lit)?)
        } else if let Some(d) = delimited(re) {
            Arm::Delimited(cdelim(&d)?)
        } else if let Some(st) = staged(re) {
            Arm::Staged(cstages(&st)?)
        } else if let Some(run) = run(re) {
            Arm::Run {
                table: class_table(&run.class)?,
                excluded: run
                    .excluded
                    .iter()
                    .map(|e| bytes_of(e))
                    .collect::<Option<Vec<_>>>()?,
            }
        } else {
            return None;
        };
        arms.push(arm);
    }
    let mut dispatch = [0u8; 256];
    for b in 0..128usize {
        let owners: Vec<usize> = (0..regexes.len())
            .filter(|&k| firsts[k][b])
            .collect();
        match owners[..] {
            [] => {}
            [k] => dispatch[b] = (k + 1) as u8,
            _ => return None, // first bytes collide: keep the group path
        }
    }
    let mut ws_table = Box::new([false; 256]);
    for &b in ws {
        ws_table[b as usize] = true;
    }
    Some(Structural {
        ws: ws_table,
        dispatch,
        arms,
    })
}

/// Literal compare as a byte loop: whole-slice equality compiles to a
/// memcmp call, which per token measured more than the scan itself.
fn lit_match(bytes: &[u8], start: usize, lit: &[u8]) -> bool {
    if bytes.len() - start < lit.len() {
        return false;
    }
    for (k, &l) in lit.iter().enumerate() {
        if bytes[start + k] != l {
            return false;
        }
    }
    true
}

impl Arm {
    /// The match length at `start`, or `None` when the token fails —
    /// the same algorithms the group arms inline (`scan`, the run
    /// walk-back, `scan_delimited`), with staged classes as table
    /// lookups (`scan_staged` semantics).
    fn scan(&self, bytes: &[u8], start: usize) -> Option<usize> {
        match self {
            Arm::Lit(lit) => {
                let len = lit.len();
                lit_match(bytes, start, lit).then_some(len)
            }
            Arm::Run { table, excluded } => {
                let mut i = start;
                while i < bytes.len() && table[bytes[i] as usize] {
                    i += 1;
                }
                let mut len = i - start;
                'walk: while len > 0 {
                    for e in excluded {
                        if e.len() == len
                            && &bytes[start..start + len] == &e[..]
                        {
                            len -= 1;
                            continue 'walk;
                        }
                    }
                    break;
                }
                (len > 0).then_some(len)
            }
            Arm::Delimited(d) => scan_cdelim(d, bytes, start),
            Arm::Staged(stages) => scan_cstaged(stages, bytes, start),
        }
    }
}

/// `scan_staged` with compiled classes: one table load per byte
/// instead of a linear class membership search.
fn scan_cstaged(
    stages: &[CStage],
    bytes: &[u8],
    start: usize,
) -> Option<usize> {
    let mut i = start;
    for stage in stages {
        match stage {
            CStage::OptChar(t) => {
                if i < bytes.len() && t[bytes[i] as usize] {
                    i += 1;
                }
            }
            CStage::Run(t) => {
                if i < bytes.len() && t[bytes[i] as usize] {
                    i += 1;
                    while i < bytes.len() && t[bytes[i] as usize] {
                        i += 1;
                    }
                } else {
                    return None;
                }
            }
            CStage::FirstDigit { lit, head, rest } => {
                if i < bytes.len() && bytes[i] == *lit {
                    i += 1; // the literal branch consumes exactly one
                } else if i < bytes.len() && head[bytes[i] as usize] {
                    i += 1;
                    while i < bytes.len() && rest[bytes[i] as usize] {
                        i += 1;
                    }
                } else {
                    return None;
                }
            }
            CStage::OptSeq(parts) => {
                let mut j = i;
                let mut ok = true;
                for part in parts {
                    match part {
                        CPart::Char(t) => {
                            if j < bytes.len() && t[bytes[j] as usize] {
                                j += 1;
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        CPart::OptChar(t) => {
                            if j < bytes.len() && t[bytes[j] as usize] {
                                j += 1;
                            }
                        }
                        CPart::Run { table, min1 } => {
                            if j < bytes.len()
                                && table[bytes[j] as usize]
                            {
                                j += 1;
                                while j < bytes.len()
                                    && table[bytes[j] as usize]
                                {
                                    j += 1;
                                }
                            } else if *min1 {
                                ok = false;
                                break;
                            }
                        }
                    }
                }
                if ok {
                    i = j;
                }
            }
        }
    }
    Some(i - start)
}

/// One validating pass: `(start, end)` pairs, one per token. Errors
/// carry the token-start offset, the same convention as the emitted
/// `lex`. Numbers keep engine maximal-munch semantics through
/// `scan_staged`'s all-or-nothing backtracking (`1e` is the number `1`,
/// then `e` fails as a token).
pub fn structural_scan(
    g: &Structural,
    input: &str,
) -> Result<Vec<(u32, u32)>, LexError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 4 + 1);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if g.ws[b as usize] {
            i += 1;
            continue;
        }
        let len = match g.dispatch[b as usize] {
            0 => return Err(LexError { offset: i }),
            a => g.arms[(a - 1) as usize]
                .scan(bytes, i)
                .ok_or(LexError { offset: i })?,
        };
        out.push((i as u32, (i + len) as u32));
        i += len;
    }
    Ok(out)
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
            Member::Staged { kind, staged } => {
                if let Some(len) = scan_staged(staged, bytes, start) {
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

fn in_class(cs: &[char], b: u8) -> bool {
    cs.contains(&(b as char))
}

/// The staged scan — reference semantics for the emitted code. Each
/// required stage that fails ends the token; each optional trial stage
/// is all-or-nothing, its bytes unconsumed on abort. Returns the match
/// length or `None` (callers fall back to the tables).
pub fn scan_staged(st: &Staged, bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    for stage in &st.stages {
        match stage {
            Stage::OptChar(cs) => {
                if i < bytes.len() && in_class(cs, bytes[i]) {
                    i += 1;
                }
            }
            Stage::Run(cs) => {
                if i < bytes.len() && in_class(cs, bytes[i]) {
                    i += 1;
                    while i < bytes.len() && in_class(cs, bytes[i]) {
                        i += 1;
                    }
                } else {
                    return None;
                }
            }
            Stage::FirstDigit { lit, head, rest } => {
                if i < bytes.len() && bytes[i] == (*lit as u32 as u8) {
                    i += 1; // the literal branch consumes exactly one
                } else if i < bytes.len() && in_class(head, bytes[i]) {
                    i += 1;
                    while i < bytes.len() && in_class(rest, bytes[i]) {
                        i += 1;
                    }
                } else {
                    return None;
                }
            }
            Stage::OptSeq(parts) => {
                let mut j = i;
                let mut ok = true;
                for part in parts {
                    match part {
                        SeqPart::Char(cs) => {
                            if j < bytes.len() && in_class(cs, bytes[j]) {
                                j += 1;
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        SeqPart::OptChar(cs) => {
                            if j < bytes.len() && in_class(cs, bytes[j]) {
                                j += 1;
                            }
                        }
                        SeqPart::Run { class, min1 } => {
                            if j < bytes.len() && in_class(class, bytes[j]) {
                                j += 1;
                                while j < bytes.len() && in_class(class, bytes[j]) {
                                    j += 1;
                                }
                            } else if *min1 {
                                ok = false;
                                break;
                            }
                        }
                    }
                }
                if ok {
                    i = j;
                }
            }
        }
    }
    Some(i - start)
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

    fn json_number() -> Re<char> {
        let d = Re::set('0'..='9');
        let int = Re::sym('0').union(Re::set('1'..='9').concat(d.clone().star()));
        let frac = Re::sym('.').concat(d.clone().plus()).opt();
        let exp = Re::set(['e', 'E'])
            .concat(Re::set(['+', '-']).opt())
            .concat(d.clone().plus())
            .opt();
        Re::sym('-').opt().concat(int).concat(frac).concat(exp)
    }

    #[test]
    fn staged_recognition() {
        let st = staged(&json_number()).expect("recognized");
        assert_eq!(st.stages.len(), 4);
        assert!(matches!(&st.stages[0], Stage::OptChar(cs) if cs == &vec!['-']));
        assert!(matches!(
            &st.stages[1],
            Stage::FirstDigit { lit: '0', head, rest }
                if head == &vec!['1','2','3','4','5','6','7','8','9']
                    && rest.len() == 10
        ));
        assert!(matches!(&st.stages[2], Stage::OptSeq(parts) if parts.len() == 2));
        assert!(matches!(&st.stages[3], Stage::OptSeq(parts) if parts.len() == 3));
    }

    #[test]
    fn staged_scan_reference() {
        let st = staged(&json_number()).unwrap();
        let scan = |s: &str| scan_staged(&st, s.as_bytes(), 0);
        // Plain integers, the leading-zero rule.
        assert_eq!(scan("0"), Some(1));
        assert_eq!(scan("0123"), Some(1));
        assert_eq!(scan("123"), Some(3));
        assert_eq!(scan("123abc"), Some(3));
        assert_eq!(scan("-0"), Some(2));
        assert_eq!(scan("-17"), Some(3));
        // Fractions and exponents, committed and aborted.
        assert_eq!(scan("3.25"), Some(4));
        assert_eq!(scan("0.1"), Some(3));
        assert_eq!(scan("1."), Some(1)); // no digit → fraction aborts
        assert_eq!(scan("1.e3"), Some(1));
        assert_eq!(scan("-2.5e10"), Some(7));
        assert_eq!(scan("1e-3"), Some(4));
        assert_eq!(scan("1E+3"), Some(4));
        assert_eq!(scan("1e"), Some(1)); // no digit → exponent aborts
        assert_eq!(scan("1e+"), Some(1));
        assert_eq!(scan("1e00"), Some(4));
        // Failures: no integer stage at all.
        assert_eq!(scan("-"), None);
        assert_eq!(scan("-."), None);
        assert_eq!(scan("--"), None);
        assert_eq!(scan("x"), None);
        assert_eq!(scan(""), None);
        // A `-` mid-number belongs to the next token.
        assert_eq!(scan("1-2"), Some(1));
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
