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
    /// Bytes ≥ 0x80 continue the run (a negated class admits them).
    /// The emitted class test is `b >= 0x80 || matches!(b, …)`.
    pub high_continues: bool,
}

impl Run {
    /// The class as a byte table: one lookup per byte, no linear scan.
    /// `high_continues` covers the bytes ≥ 0x80 only — initializing
    /// the whole table to it was D5's first find (every low byte
    /// "continuing" a negated class), invisible to the emitted-code
    /// differentials because the emitted tables are built correctly
    /// and this table feeds only the reference walks.
    pub fn table(&self) -> [bool; 256] {
        let mut t = [false; 256];
        if self.high_continues {
            for b in 0x80..256 {
                t[b] = true;
            }
        }
        for &c in &self.class {
            if (c as u32) < 0x80 {
                t[c as u32 as usize] = true;
            }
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
    /// How the body scans. `Plain` (body = the needle complement,
    /// close = needle + more) rides the SWAR needle skip; `Dfa`
    /// carries `body · close` compiled to its own automaton
    /// (derived-run bodies — XML's `( [^-] | - [^-] )* '-'?` forbids
    /// `--` where the plain complement would allow it), walked to the
    /// last accepting position: maximal munch by construction,
    /// escapes folded in.
    pub body: BodyScan,
}

/// Is per-`u8` stepping of this char-DFA sound? True when every
/// state's "other"-class target absorbs further "other" steps
/// (multi-byte UTF-8 chars are a run of other-bytes; one char step
/// may then be replayed as several byte steps without divergence).
/// The derived bodies (comments, CDATA, PIs) qualify: body states
/// self-loop on other.
pub fn dfa_byte_safe(d: &crate::re::Dfa<char>) -> bool {
    let probe = char::REPLACEMENT_CHARACTER; // any char in no leaf set
    let n = d.state_count();
    for s in 0..n {
        let t = d.step_sym(s as u32, &probe);
        if t == 0 {
            continue;
        }
        let t2 = d.step_sym(t, &probe);
        if t2 != t {
            return false;
        }
    }
    true
}

/// The body scan strategy of a [`Delimited`] token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyScan {
    /// Body = ASCII-complement of the needles; the fast path.
    Plain,
    /// `body · close` compiled; the exact path.
    Dfa(crate::re::Dfa<char>),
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
        // A negated class: membership is the ASCII complement (high
        // bytes ride the run's `high_continues`, not the class).
        Re::SetNot(excluded) if excluded.iter().all(|c| (*c as u32) < 128) => {
            Some(
                (0u32..128)
                    .filter_map(char::from_u32)
                    .filter(|c| !excluded.contains(c))
                    .collect(),
            )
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

/// A concatenation flattened to its part list (nested `Concat`s
/// spliced); a lone non-concat node is a one-element list.
fn flat_parts(re: &Re<char>) -> Option<Vec<&Re<char>>> {
    match re {
        Re::Concat(parts) => {
            let mut out = Vec::with_capacity(parts.len());
            for p in parts {
                match p {
                    Re::Concat(_) => out.extend(flat_parts(p)?),
                    other => out.push(other),
                }
            }
            Some(out)
        }
        other => Some(vec![other]),
    }
}

/// A fixed literal, if the expression is one.
pub fn literal(re: &Re<char>) -> Option<Vec<char>> {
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
fn run_raw(re: &Re<char>) -> Option<Run> {
    let parts = flat_parts(re)?;
    if parts.len() == 2
        && let Re::Star(tail) = parts[1]
        && let (Some(head), Some(rest)) = (char_class(parts[0]), char_class(tail))
        && head.iter().all(|c| rest.contains(c))
    {
        let high = matches!(parts[0], Re::SetNot(_));
        Some(Run {
            class: rest,
            excluded: Vec::new(),
            high_continues: high,
        })
    } else {
        None
    }
}

/// The run shape with exclusions, if the expression is one: an
/// intersection whose members are one run and any number of
/// complemented literals (the canonical form of `a − "let" − "in"`).
pub fn run(re: &Re<char>) -> Option<Run> {
    let Re::Inter(parts) = re else {
        return run_raw(re);
    };
    let mut base = None;
    let mut excluded = Vec::new();
    for p in parts {
        if let Some(mut r) = run_raw(p)
            && base.is_none()
        {
            r.excluded = Vec::new();
            base = Some(r);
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
    let mut r = base?;
    r.excluded = excluded;
    Some(r)
}

/// Recognizes `open · (body | escapes)* · close` — the open and close
/// are literal runs of any length (a leading run of `Sym`s, one
/// `Star`, a trailing run of `Sym`s), so `<!-- … -->` qualifies the
/// same way `"…"` does.
pub fn delimited(re: &Re<char>) -> Option<Delimited> {
    let parts = flat_parts(re)?;
    // Split into leading literal run, one Star, trailing literal run.
    let lead = parts
        .iter()
        .take_while(|p| matches!(p, Re::Sym(_)))
        .count();
    let trail = parts
        .iter()
        .rev()
        .take_while(|p| matches!(p, Re::Sym(_)))
        .count();
    if lead == 0 || trail == 0 || lead + trail >= parts.len() {
        return None; // open, close, and at least one middle part
    }
    let open: Vec<char> = parts[..lead]
        .iter()
        .filter_map(|p| match p {
            Re::Sym(c) => Some(*c),
            _ => None,
        })
        .collect();
    let close: Vec<char> = parts[parts.len() - trail..]
        .iter()
        .filter_map(|p| match p {
            Re::Sym(c) => Some(*c),
            _ => None,
        })
        .collect();
    // The middle: any expression (a lone Star for plain bodies, a
    // Star plus trailing-run literals for derived bodies — `(…)*
    // '-'?` — or anything else the DFA path can carry).
    let middle_parts = &parts[lead..parts.len() - trail];
    if middle_parts.is_empty() {
        return None;
    }
    let middle = Re::concat_all(middle_parts.iter().map(|p| (*p).clone()).collect::<Vec<_>>());
    // Inner: a union of [body, escapes…] or a lone body.
    let members: Vec<&Re<char>> = match &middle {
        Re::Star(inner) => match inner.as_ref() {
            Re::Union(set) => set.iter().collect(),
            other => vec![other],
        },
        other => vec![other],
    };
    let mut body: Option<Vec<char>> = None; // the excluded set
    let mut escapes: Vec<(char, &Re<char>)> = Vec::new();
    let mut derived = false; // body continuations beyond plain+escapes
    for m in &members {
        match m {
            Re::SetNot(excluded) if body.is_none() => {
                body = Some(excluded.iter().copied().collect())
            }
            Re::Concat(esc) => match esc.first() {
                Some(Re::Sym(first)) => escapes.push((*first, m)),
                _ => {}
            },
            _ => {}
        }
    }
    // An escape's tail is Syms/Sets; a derived-run continuation
    // (`- [^-]`) has a class-negated tail — it is body, not escape,
    // and routes the whole token to the exact DFA path.
    for (_, m) in &escapes {
        let Re::Concat(esc) = *m else { continue };
        // Escape-shaped tails: Syms/Sets, and multi-char literals
        // (a Concat of Syms — `& "lt"`); class-negated tails
        // (`- [^-]`) are derived-run continuations, not escapes.
        let escape_shaped = esc[1..].iter().all(|p| {
            matches!(p, Re::Sym(_) | Re::Set(_) | Re::Complement(_))
                || matches!(p, Re::Concat(cs)
                    if cs.iter().all(|c| matches!(c, Re::Sym(_))))
        });
        if !escape_shaped {
            derived = true;
        }
    }
    if !members
        .iter()
        .all(|m| {
            matches!(m, Re::SetNot(_))
                || matches!(m, Re::Concat(c) if matches!(c.first(), Some(Re::Sym(_))))
        })
    {
        derived = true;
    }
    if derived {
        // Exact path: the whole `body* · close` tail as one automaton;
        // maximal munch is the last accepting position, escapes
        // included, no shape guessing.
        let close_re = Re::concat_all(close.iter().map(|&c| Re::sym(c)));
        // The middle appears once, exactly as the token spells it —
        // starring it would repeat a derived body's trailing-run
        // suffix (`(…)* '-'?` starred allows `a--b`).
        let tail = middle.clone().concat(close_re);
        let dfa = tail.compile_dfa().ok()?;
        // Emitted scans step bytes; only byte-safe automata qualify.
        if !dfa_byte_safe(&dfa) {
            return None;
        }
        return Some(Delimited {
            open,
            close,
            escapes: None,
            needles: Vec::new(),
            body: BodyScan::Dfa(dfa),
        });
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
    let mut real_escapes: Vec<(char, &Re<char>)> = Vec::new();
    for (e, re) in &escapes {
        let Re::Concat(esc) = re else {
            continue; // not escape-shaped: a body alternative
        };
        // An escape's tail is Syms/Sets; a derived-run continuation
        // (`- [^-]`) has a SetNot tail and is body, not escape.
        let escape_shaped = esc[1..]
            .iter()
            .all(|p| matches!(p, Re::Sym(_) | Re::Set(_) | Re::Complement(_)));
        if !escape_shaped {
            continue;
        }
        real_escapes.push((*e, re));
    }
    for (e, re) in &real_escapes {
        match esc0 {
            None => esc0 = Some(*e),
            Some(prev) if prev != *e => return None,
            Some(_) => {}
        }
        let Re::Concat(esc) = re else {
            unreachable!("filtered above");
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
        body: BodyScan::Plain,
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
///
/// That measurement is out of date. On real documents the structural pass, which
/// does run stage code, reads `canada.json` at 2,966 MB/s against `lex`'s 655 and
/// `numbers.json` at 2,364 against 633. Those two surfaces differ in more than
/// numbers, and no group emission for stages exists yet, so nothing here has changed.
pub fn member(kind: usize, re: &Re<char>) -> Option<Member> {
    if let Some(lit) = literal(re) {
        return Some(Member::Lit { kind, lit });
    }
    if let Some(d) = delimited(re) {
        // Groups are the fast path: only plain-complement bodies ride
        // them (the emitted arm is the SWAR needle skip). Derived
        // bodies with their DFA tails belong to the structural path.
        if d.body == BodyScan::Plain {
            return Some(Member::Delimited { kind, d });
        }
        return None;
    }
    run(re).map(|run| Member::Run { kind, run })
}

/// Plans groups over the token regexes: a byte dispatches to a group
/// when every token that can start there has a Run or Literal matcher.
/// First bytes come from the over-approximating syntactic view
/// ([`first_ascii`]) — [`plan_with_firsts`] takes them as a parameter
/// (the planner passes the exact productive sets from [`crate::facts`]).
pub fn plan(regexes: &[Re<char>]) -> Plan {
    let firsts: Vec<[bool; 128]> = regexes.iter().map(first_ascii).collect();
    plan_with_firsts(regexes, &firsts)
}

/// [`plan`] over caller-supplied first-byte tables.
pub fn plan_with_firsts(regexes: &[Re<char>], firsts: &[[bool; 128]]) -> Plan {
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

/// A raw structural arm: the shape data the `lexer!` macro emits
/// scanner code from — every class becomes constant patterns, so the
/// emitted `structural` carries no descriptor and no interpretation.
#[derive(Debug, Clone)]
pub enum StructuralArm {
    /// A fixed literal (punctuation or keyword).
    Lit(Vec<char>),
    /// A class run `C+`, optionally minus exact exclusions.
    Run(Run),
    /// Open/body/escapes/close.
    Delimited(Delimited),
    /// Staged maximal munch (numbers).
    Staged(Staged),
    /// A shared-first-byte family (XML's `<`-group): the prefix, then
    /// one arm per continuation plus the prefix itself as its own
    /// (shortest) token, tried longest-first — maximal munch as a
    /// ladder. Built by the family gate (docs/family-gate.md);
    /// emission lands nested match arms.
    Family(Family),
}

/// The shared-prefix family arm: the shared literal `prefix`, the
/// candidates extending it keyed by their next byte, and the prefix
/// alone as the shortest token (the fallback — maximal munch as a
/// ladder, longest candidates first). Kinds ride every completion
/// point so `kind_at` can walk the trie on the input.
#[derive(Debug, Clone)]
pub struct Family {
    /// The shared literal prefix from the token start (ASCII).
    pub prefix: Vec<char>,
    /// The prefix alone completes this token kind, if it is one.
    pub bare: Option<usize>,
    /// Candidates by the byte after the prefix. Construction check 2
    /// (pairwise-disjoint token languages) makes the residues under a
    /// shared prefix disjoint, so the byte selects at most one.
    pub branches: Vec<FamilyBranch>,
}

/// One continuation of a family prefix.
#[derive(Debug, Clone)]
pub enum FamilyBranch {
    /// The token completes after these bytes, beginning with the
    /// branch's lead (`</` under `<`: residue `/`).
    Lit { kind: usize, lit: Vec<char> },
    /// A delimited continuation (`<? … ?>` under `<`).
    Delimited { kind: usize, d: Delimited },
    /// Deeper sharing: the residues share another byte (`<!` →
    /// `-`/`[`); the nested family's prefix includes the whole lead.
    Nested(Box<Family>),
}

impl Family {
    /// The branch's lead byte — the dispatch key.
    pub fn branch_lead(b: &FamilyBranch) -> char {
        match b {
            FamilyBranch::Lit { lit, .. } => lit[0],
            FamilyBranch::Delimited { d, .. } => d.open[0],
            FamilyBranch::Nested(f) => f.prefix[f.prefix.len() - 1],
        }
    }
}

fn arm_ascii(arm: &StructuralArm) -> bool {
    let ascii = |cs: &[char]| cs.iter().all(|c| (*c as u32) < 128);
    match arm {
        StructuralArm::Lit(lit) => ascii(lit),
        StructuralArm::Run(run) => {
            ascii(&run.class) && run.excluded.iter().all(|e| ascii(e))
        }
        StructuralArm::Delimited(d) => {
            ascii(&d.open)
                && ascii(&d.close)
                && d.escapes.as_ref().is_none_or(|(e0, kinds)| {
                    (*e0 as u32) < 128
                        && kinds.iter().all(|k| match k {
                            Escape::Simple(f) => ascii(f),
                            Escape::Hex {
                                marker,
                                digits,
                                ..
                            } => (*marker as u32) < 128 && ascii(digits),
                        })
                })
        }
        StructuralArm::Staged(st) => {
            // `staged` already rejects non-ASCII classes.
            let _ = st;
            true
        }
        StructuralArm::Family(f) => {
            ascii(&f.prefix)
                && f.branches.iter().all(|b| match b {
                    FamilyBranch::Lit { lit, .. } => ascii(lit),
                    FamilyBranch::Delimited { d, .. } => arm_ascii(&StructuralArm::Delimited(d.clone())),
                    FamilyBranch::Nested(inner) => {
                        arm_ascii(&StructuralArm::Family((**inner).clone()))
                    }
                })
        }
    }
}

/// The structural gate — simdjson's stage-1 architecture licensed by
/// the construction checks: every token reduces to one of the four
/// member shapes, first bytes are pairwise disjoint (the strict
/// dispatch of data grammars — JSON, TOML-ish, S-expr; operator-munch
/// grammars like `==` vs `=` deliberately keep the group/automaton
/// path), and all shape contents are ASCII. Returns the arms indexed
/// by token kind and the dispatch table (byte → token + 1, 0 =
/// nothing starts there). `None` keeps the grammar on the other paths.
/// Peels `n` leading literal chars off `re` (a family prefix); `None`
/// when the head is not a literal run at least that long. Returns
/// `Eps` for a member that ends exactly at the prefix.
fn strip_lit(re: &Re<char>, n: usize) -> Option<Re<char>> {
    if n == 0 {
        return Some(re.clone());
    }
    if let Re::Sym(_) = re {
        return if n == 1 { Some(Re::Eps) } else { None };
    }
    let parts = flat_parts(re)?;
    let mut rest: Vec<Re<char>> = Vec::new();
    let mut to_strip = n;
    for p in parts {
        if to_strip > 0 {
            match p {
                Re::Sym(_) => to_strip -= 1,
                _ => return None,
            }
        } else {
            rest.push(p.clone());
        }
    }
    if to_strip > 0 {
        return None;
    }
    Some(Re::concat_all(rest))
}

/// Builds the family trie for the members sharing `prefix`. The
/// residues (after stripping) split by their lead byte: singletons
/// become Lit/Delimited branches, shared leads nest one level deeper.
fn family(prefix: &[char], members: &[(usize, Re<char>)]) -> Option<Family> {
    let mut bare = None;
    // (kind, residue after `prefix`, the full regex) — the residue
    // classifies and leads, the full regex recurses (nested families
    // strip their own deeper prefix from the original, never twice).
    let mut residues: Vec<(usize, Re<char>, Re<char>)> = Vec::new();
    for (kind, re) in members {
        match strip_lit(re, prefix.len())? {
            Re::Eps => {
                if bare.replace(*kind).is_some() {
                    return None; // two members are the prefix: not disjoint
                }
            }
            rest => residues.push((*kind, rest, re.clone())),
        }
    }
    // The lead byte of a residue: its first leading `Sym`.
    let lead = |re: &Re<char>| -> Option<char> {
        let parts = flat_parts(re)?;
        match parts.first() {
            Some(Re::Sym(c)) => Some(*c),
            _ => None,
        }
    };
    let mut leads: Vec<char> = residues
        .iter()
        .map(|(_, r, _)| lead(r))
        .collect::<Option<Vec<_>>>()?;
    leads.sort_unstable();
    leads.dedup();
    let mut branches: Vec<FamilyBranch> = Vec::new();
    for c in leads {
        let group: Vec<(usize, Re<char>)> = residues
            .iter()
            .filter(|(_, r, _)| lead(r) == Some(c))
            .map(|(k, _, full)| (*k, full.clone()))
            .collect();
        let branch = if group.len() == 1 {
            let residue = residues
                .iter()
                .find(|(_, r, _)| lead(r) == Some(c))
                .map(|(_, r, _)| r.clone())?;
            let (kind, _) = group.into_iter().next()?;
            if let Some(lit) = literal(&residue) {
                FamilyBranch::Lit { kind, lit }
            } else if let Some(d) = delimited(&residue) {
                // v1 family emission walks exact DFA bodies (escapes
                // folded in); plain-complement branches keep the SWAR
                // machinery that lives in the standalone arm.
                match d.body {
                    BodyScan::Dfa(_) => FamilyBranch::Delimited { kind, d },
                    BodyScan::Plain => return None,
                }
            } else {
                // Run/Staged continuations: v1 of the family gate
                // declines (wildcard-ladder semantics — see
                // docs/family-gate.md).
                return None;
            }
        } else {
            let mut deeper = prefix.to_vec();
            deeper.push(c);
            FamilyBranch::Nested(Box::new(family(&deeper, &group)?))
        };
        branches.push(branch);
    }
    if branches.is_empty() {
        return None; // a bare-only family is a plain literal
    }
    Some(Family {
        prefix: prefix.to_vec(),
        bare,
        branches,
    })
}

pub fn structural_arms(
    regexes: &[Re<char>],
    ws: &[u8],
) -> Option<(Vec<StructuralArm>, [u8; 256])> {
    let firsts: Vec<[bool; 128]> = regexes.iter().map(first_ascii).collect();
    structural_arms_with_firsts(regexes, ws, &firsts)
}

/// [`structural_arms`] over caller-supplied first-byte tables — the
/// planner passes the exact productive sets from [`crate::facts`].
pub fn structural_arms_with_firsts(
    regexes: &[Re<char>],
    ws: &[u8],
    firsts: &[[bool; 128]],
) -> Option<(Vec<StructuralArm>, [u8; 256])> {
    structural_arms_explained(regexes, ws, firsts).ok()
}

/// Why a lexer's tokens are not each scanned by a shape of their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decline {
    /// More tokens than a byte of dispatch names: this many.
    Tokens(usize),
    /// Whitespace that is not ASCII.
    Whitespace,
    /// The token of this kind is no literal, run, delimited or staged shape.
    Shape(usize),
    /// The shape of this kind's token has a character past ASCII in it.
    NotAscii(usize),
    /// More than one token goes on over bytes past ASCII: these kinds.
    High(Vec<usize>),
    /// These kinds begin with this byte and share no prefix a family is made of.
    Shared { byte: u8, kinds: Vec<usize> },
}

/// [`structural_arms_with_firsts`], with why where there are none.
pub fn structural_arms_explained(
    regexes: &[Re<char>],
    ws: &[u8],
    firsts: &[[bool; 128]],
) -> Result<(Vec<StructuralArm>, [u8; 256]), Decline> {
    if regexes.len() > 254 {
        return Err(Decline::Tokens(regexes.len()));
    }
    if ws.iter().any(|&b| b >= 0x80) {
        return Err(Decline::Whitespace);
    }
    let mut arms: Vec<StructuralArm> = Vec::with_capacity(regexes.len());
    for (kind, re) in regexes.iter().enumerate() {
        let arm = if let Some(lit) = literal(re) {
            StructuralArm::Lit(lit)
        } else if let Some(d) = delimited(re) {
            StructuralArm::Delimited(d)
        } else if let Some(st) = staged(re) {
            StructuralArm::Staged(st)
        } else if let Some(run) = run(re) {
            StructuralArm::Run(run)
        } else {
            return Err(Decline::Shape(kind));
        };
        if !arm_ascii(&arm) {
            return Err(Decline::NotAscii(kind));
        }
        arms.push(arm);
    }
    let mut dispatch = [0u8; 256];
    // Bytes ≥ 0x80 belong to the (at most one, by check 2) run that
    // continues on high bytes: a negated-class token like XML's Word
    // starts on UTF-8 lead bytes as surely as on letters.
    let high_kinds: Vec<usize> = arms
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            matches!(a, StructuralArm::Run(r) if r.high_continues)
        })
        .map(|(k, _)| k)
        .collect();
    if high_kinds.len() > 1 {
        return Err(Decline::High(high_kinds));
    }
    for b in 0xc2..=0xf4usize {
        dispatch[b] = high_kinds.first().map(|&k| (k + 1) as u8).unwrap_or(0);
    }
    for b in 0..128usize {
        let owners: Vec<usize> = (0..regexes.len())
            .filter(|&k| firsts[k][b])
            .collect();
        match owners[..] {
            [] => {}
            [k] => dispatch[b] = (k + 1) as u8,
            _ => {
                // First bytes collide: try the prefix-family trie
                // (docs/family-gate.md); None keeps the group path.
                let members: Vec<(usize, Re<char>)> = owners
                    .iter()
                    .map(|&k| (k, regexes[k].clone()))
                    .collect();
                let shared = || Decline::Shared { byte: b as u8, kinds: owners.clone() };
                let fam = family(&[b as u8 as char], &members).ok_or_else(shared)?;
                let arm = StructuralArm::Family(fam);
                if !arm_ascii(&arm) {
                    return Err(shared());
                }
                arms.push(arm);
                dispatch[b] = arms.len() as u8; // arm index + 1
            }
        }
    }
    Ok((arms, dispatch))
}

/// The reference scan of one structural arm: the arm's shape decides
/// the match exactly as the emitted code does. This is the D5
/// verifier's walker — the differential pins it against each token's
/// own language matcher (`Re::longest_prefix`), so a recognizer that
/// accepts a shape not equal to the token's language cannot ship
/// silently; the prose soundness conditions become a test.
pub fn scan_arm(
    arm: &StructuralArm,
    bytes: &[u8],
    start: usize,
) -> Option<usize> {
    match arm {
        StructuralArm::Lit(lit) => {
            let len = lit.len();
            (bytes.len() - start >= len
                && chars_eq_bytes(lit, &bytes[start..start + len]))
                .then_some(len)
        }
        StructuralArm::Run(run) => {
            // The run walk from `scan`: longest class run, then walk
            // back through exact exclusions (the language is C+ minus
            // strings, so the longest valid prefix steps down while it
            // equals an exclusion).
            let table = run.table();
            let mut i = start;
            while i < bytes.len() && table[bytes[i] as usize] {
                i += 1;
            }
            let mut len = i - start;
            'walk: while len > 0 {
                for e in &run.excluded {
                    if e.len() == len
                        && chars_eq_bytes(e, &bytes[start..start + len])
                    {
                        len -= 1;
                        continue 'walk;
                    }
                }
                break;
            }
            (len > 0).then_some(len)
        }
        StructuralArm::Delimited(d) => scan_delimited(d, bytes, start),
        StructuralArm::Staged(st) => scan_staged(st, bytes, start),
        StructuralArm::Family(f) => {
            scan_family(f, bytes, start).map(|(_, len)| len)
        }
    }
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
fn open_char_len(open: &[char]) -> usize {
    open.len()
}

pub fn scan_delimited(d: &Delimited, bytes: &[u8], start: usize) -> Option<usize> {
    let open = ascii_bytes(&d.open)?;
    if bytes.len() - start < open.len() || &bytes[start..start + open.len()] != &open {
        return None;
    }
    if let BodyScan::Dfa(tail) = &d.body {
        // The whole `body* · close` tail as one automaton: maximal
        // munch is the last accepting position. Input is UTF-8 (these
        // scanners run on `&str`-backed bytes), so chars step cleanly.
        let text = std::str::from_utf8(&bytes[start..]).ok()?;
        let mut state = tail.start();
        let mut last: Option<usize> =
            tail.is_accepting(state).then_some(open.len());
        for (i, ch) in text.char_indices().skip(open_char_len(&d.open)) {
            state = tail.step_sym(state, &ch);
            if state == tail.dead() {
                break;
            }
            if tail.is_accepting(state) {
                last = Some(i + ch.len_utf8());
            }
        }
        return last;
    }
    let close = ascii_bytes(&d.close)?;
    // When the escape mark is the close mark (SQL `''`), a greedy
    // escape can eat what would have closed the token; the emitted
    // arm records every such position and falls back to the latest at
    // EOF — the reference mirrors it (D5 found the gap: `'''`).
    let esc_is_close = d.escapes.as_ref().is_some_and(|(e0, _)| {
        (*e0 as u32 as u8) == (d.close[0] as u32 as u8)
    });
    let mut alt_close: Option<usize> = None;
    let mut i = start + open.len();
    loop {
        // Body: everything that is not a needle.
        while i < bytes.len() && !d.needles.contains(&bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            if let Some(a) = alt_close
                && a + close.len() <= bytes.len()
                && &bytes[a..a + close.len()] == &close
            {
                return Some(a + close.len() - start);
            }
            return None; // unterminated
        }
        let needle = bytes[i];
        // Escapes first: greedy, and they extend the match past what an
        // early close would give.
        if let Some((esc0, kinds)) = &d.escapes
            && needle == (*esc0 as u32 as u8)
        {
            if esc_is_close {
                alt_close = Some(i);
            }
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

/// The reference family scan — the trie walk the emitted code will
/// perform: the byte after the prefix selects a branch (nested
/// recursion when residues share it), a failed long candidate falls
/// back to the prefix-alone token, exactly maximal munch over
/// disjoint residues. `(kind, len)` from `start`, or `None` when no
/// family member matches.
pub fn scan_family(f: &Family, bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let plen = f.prefix.len();
    let rest = bytes.len() - start;
    if rest < plen {
        return None; // the prefix itself does not fit
    }
    if rest == plen {
        return f.bare.map(|kind| (kind, plen));
    }
    let b = bytes[start + plen];
    let bare = || f.bare.map(|kind| (kind, plen));
    for branch in &f.branches {
        match branch {
            FamilyBranch::Lit { kind, lit } => {
                if lit[0] as u32 as u8 != b {
                    continue;
                }
                let total = plen + lit.len();
                if rest >= total
                    && chars_eq_bytes(lit, &bytes[start + plen..start + total])
                {
                    return Some((*kind, total));
                }
                return bare(); // the longer candidate failed: munch falls back
            }
            FamilyBranch::Delimited { kind, d } => {
                if d.open[0] as u32 as u8 != b {
                    continue;
                }
                if let Some(res_len) = scan_delimited(d, bytes, start + plen) {
                    return Some((*kind, plen + res_len));
                }
                return bare();
            }
            FamilyBranch::Nested(inner) => {
                if Family::branch_lead(branch) as u32 as u8 != b {
                    continue;
                }
                // The nested family's prefix includes ours and the
                // lead, and its scan is already from `start`.
                if let Some(hit) = scan_family(inner, bytes, start) {
                    return Some(hit);
                }
                return bare();
            }
        }
    }
    bare()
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
        // The greedy escape ate the close, the EOF fallback takes the
        // last esc₀==close₀ position: `'a'` — the language's answer
        // (D5 found the reference returning None here).
        assert_eq!(scan("'a''"), Some(3));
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

    #[test]
    fn family_gate_builds_the_xml_trie() {
        use super::*;
        let sym = Re::sym;
        let str_ = |t: &str| Re::string(t.chars());
        let body = |cs: &[char]| Re::not_set(cs.to_vec());
        // The < family: Lt, LtSlash, Comment, Cdata, PI — plus a Word
        // and Gt so the grammar is whole.
        let not_dash = body(&['-']);
        let dash_then_not = sym('-').concat(not_dash.clone());
        let comment = str_("<!--")
            .concat(not_dash.clone().union(dash_then_not.clone()).star())
            .concat(str_("-->"));
        let cdata = str_("<![CDATA[")
            .concat(
                body(&[']'])
                    .union(sym(']').concat(body(&[']'])))
                    .star(),
            )
            .concat(str_("]]>"));
        let pi = str_("<?")
            .concat(body(&['?']).union(sym('?').concat(body(&['?', '>']))).star())
            .concat(str_("?>"));
        let lt = sym('<');
        let lt_slash = str_("</");
        let word = body(&['<', '>', '/', '&', '=', '"', '\'', ' ', '\t', '\n', '\r']).plus();
        let gt = sym('>');
        let regexes = vec![lt, lt_slash, comment, cdata, pi, word, gt];
        let ws: Vec<u8> = vec![b' ', b'\t', b'\n', b'\r'];
        let (arms, dispatch) = structural_arms(&regexes, &ws).expect("the xml-ish set qualifies");
        assert!(dispatch[b'<' as usize] != 0);
        let fam = match &arms[dispatch[b'<' as usize] as usize - 1] {
            StructuralArm::Family(f) => f,
            other => panic!("expected a family at '<', got {other:?}"),
        };
        assert_eq!(fam.prefix, vec!['<']);
        assert_eq!(fam.bare, Some(0)); // Lt
        assert_eq!(fam.branches.len(), 3, "{:?}", fam.branches);
        let lead = |b: &FamilyBranch| Family::branch_lead(b);
        assert!(fam.branches.iter().any(|b| lead(b) == '/' && matches!(b, FamilyBranch::Lit { kind: 1, .. })));
        assert!(fam.branches.iter().any(|b| lead(b) == '?' && matches!(b, FamilyBranch::Delimited { kind: 4, .. })));
        let nested = fam
            .branches
            .iter()
            .find(|b| lead(b) == '!')
            .expect("the ! branch nests");
        match nested {
            FamilyBranch::Nested(inner) => {
                assert_eq!(inner.prefix, vec!['<', '!']);
                assert_eq!(inner.bare, None);
                assert_eq!(inner.branches.len(), 2);
                assert!(inner.branches.iter().any(|b| lead(b) == '-' && matches!(b, FamilyBranch::Delimited { kind: 2, .. })));
                assert!(inner.branches.iter().any(|b| lead(b) == '[' && matches!(b, FamilyBranch::Delimited { kind: 3, .. })));
            }
            other => panic!("expected nesting, got {other:?}"),
        }
    }

    #[test]
    fn scan_family_is_maximal_munch() {
        use super::*;
        let sym = Re::sym;
        let str_ = |t: &str| Re::string(t.chars());
        let body = |cs: &[char]| Re::not_set(cs.to_vec());
        // The shipped bodies: derived alternations plus the trailing
        // needle run before the close (`'-'?` and friends).
        let comment = str_("<!--")
            .concat(body(&['-']).union(sym('-').concat(body(&['-']))).star())
            .concat(sym('-').opt())
            .concat(str_("-->"));
        let cdata = str_("<![CDATA[")
            .concat(
                body(&[']'])
                    .union(sym(']').concat(body(&[']'])))
                    .union(sym(']').concat(sym(']')).concat(sym(']').star()).concat(body(&['>', ']']))).star(),
            )
            .concat(sym(']').opt())
            .concat(sym(']').star())
            .concat(str_("]]>"));
        let pi = str_("<?")
            .concat(body(&['?']).union(sym('?').concat(sym('?').star()).concat(body(&['?', '>']))).star())
            .concat(sym('?').star())
            .concat(str_("?>"));
        let regexes = vec![sym('<'), str_("</"), comment, cdata, pi];
        let ws: Vec<u8> = vec![b' '];
        let (arms, dispatch) = structural_arms(&regexes, &ws).unwrap();
        let fam = match &arms[dispatch[b'<' as usize] as usize - 1] {
            StructuralArm::Family(f) => f,
            other => panic!("{other:?}"),
        };
        // (input-from-<, expected (kind, len)) — kind 0=lt 1=ltslash
        // 2=comment 3=cdata 4=pi.
        for (text, want) in [
            ("<", Some((0usize, 1usize))),
            ("<x", Some((0, 1))),                  // no branch for x: bare
            ("</", Some((1, 2))),
            ("</x", Some((1, 2))),
            ("<!", Some((0, 1))),                  // nested fails: bare
            ("<!-->", Some((0, 1))),               // incomplete comment: bare
            ("<!---->", Some((2, 7))),             // empty comment
            ("<!--a--->", Some((2, 9))),
            ("<![CDATA[x]]>", Some((3, 13))),
            ("<![CDATA[arr[1]]]>", Some((3, 18))),
            ("<?xml ?>", Some((4, 8))),
            ("<?a???>", Some((4, 7))),
            ("", None),
        ] {
            let got = scan_family(fam, text.as_bytes(), 0);
            assert_eq!(got, want, "on {text:?}");
        }
    }
}
