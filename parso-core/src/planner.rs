//! The middle-end's planner: one entry point deciding, per mode, how
//! the emitters scan this lexer's tokens.
//!
//! Today the planner **delegates** to the shape gates — [`shape::plan`]
//! for `Mode::Lex` (the group path + table fallback) and
//! [`shape::structural_arms`] for `Mode::Structural` (the
//! all-or-nothing simdjson-style pass) — and adds what they never had:
//! a readable rendering ([`Planned::dump`]) so a plan can be pinned,
//! diffed, and printed (`PARSO_DUMP=plan`). The golden-plan tests hold
//! the planner to byte-identical output while its internals change.
//!
//! The direction the rungs are walking: the shape recognizers become
//! *proposers* whose arms are verified against [`crate::facts`] before
//! emission trusts them, and the over-approximating `first_ascii`
//! tables give way to the exact productive firsts. Both changes are
//! gated here, behind a stable entry and a pinned dump.

use crate::re::Re;
use crate::shape::{self, Plan, StructuralArm};

/// Which emission policy is being planned over the same token facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The `lex` policy: per-byte groups of Run/Lit/Plain-Delimited
    /// matchers, everything else to the merged-tables fallback.
    Lex,
    /// The `structural` policy: one validating pass, every token a
    /// specialized arm — literals, class runs, delimited bodies,
    /// staged numbers, shared-prefix families.
    Structural,
}

/// A planned scanner. One lexer plans once per [`Mode`]; the modes
/// stay distinct policies (measured separately — convergence, if it
/// ever wins, will be a measured decision recorded here).
#[derive(Debug, Clone)]
pub enum Planned {
    Groups(Plan),
    Structural {
        arms: Vec<StructuralArm>,
        dispatch: [u8; 256],
    },
}

/// Plans one mode over a checked token set. `None` only for
/// `Mode::Structural` when the shape gate declines (a token no arm
/// shape covers, non-ASCII shape content, >254 tokens, a trie too
/// deep) — `Mode::Lex` always plans; its residue is the fallback.
pub fn plan(regexes: &[Re<char>], ws: &[u8], mode: Mode) -> Option<Planned> {
    match mode {
        Mode::Lex => Some(Planned::Groups(shape::plan(regexes))),
        Mode::Structural => {
            let (arms, dispatch) = shape::structural_arms(regexes, ws)?;
            Some(Planned::Structural { arms, dispatch })
        }
    }
}

/// Plans with the **exact** productive first bytes from the canonical
/// analysis ([`crate::facts`]) — the route the macro takes (it already
/// holds the checked lexer). Equivalent to [`plan`] wherever the
/// syntactic view was already exact — the golden tests assert both
/// routes dump identically over the real grammars — and tighter where
/// [`shape::first_ascii`] over-approximates (`Complement` admits all
/// bytes, `Inter` intersects the over-approximations), which can only
/// shrink groups: fewer failing matchers to trial, never a missing
/// one.
pub fn plan_verified(
    lexer: &crate::lex::Lexer<char>,
    regexes: &[Re<char>],
    ws: &[u8],
    mode: Mode,
) -> Option<Planned> {
    let facts = crate::facts::TokenFacts::analyze(lexer)?;
    plan_over(&facts, regexes, ws, mode)
}

/// [`plan_verified`]'s body over a **precomputed** analysis — the
/// macro's entry now that it analyzes once and shares the facts across
/// both modes, the fallback tables, and the scanner statics (the
/// grammar compiles a single time at expansion).
pub fn plan_over(
    facts: &crate::facts::TokenFacts,
    regexes: &[Re<char>],
    ws: &[u8],
    mode: Mode,
) -> Option<Planned> {
    let firsts = facts.ascii_firsts();
    match mode {
        Mode::Lex => Some(Planned::Groups(shape::plan_with_firsts(
            regexes, &firsts,
        ))),
        Mode::Structural => {
            let (arms, dispatch) =
                shape::structural_arms_with_firsts(regexes, ws, &firsts)?;
            Some(Planned::Structural { arms, dispatch })
        }
    }
}

impl Planned {
    /// The mode this plan serves.
    pub fn mode(&self) -> Mode {
        match self {
            Planned::Groups(_) => Mode::Lex,
            Planned::Structural { .. } => Mode::Structural,
        }
    }

    /// A stable, readable rendering — the golden-plan tests pin this
    /// byte-for-byte, so planner internals may change only when the
    /// plan itself does (and then the golden moves with a reason).
    pub fn dump(&self) -> String {
        let mut out = String::new();
        match self {
            Planned::Groups(plan) => {
                out.push_str("plan: lex\n");
                for (gi, g) in plan.groups.iter().enumerate() {
                    out.push_str(&format!("  group {}\n", gi));
                    for m in &g.members {
                        out.push_str(&format!("    {}\n", dump_member(m)));
                    }
                }
            }
            Planned::Structural { arms, dispatch } => {
                out.push_str("plan: structural\n");
                for (k, arm) in arms.iter().enumerate() {
                    out.push_str(&format!("  arm {k}: {}\n", dump_arm(arm)));
                }
                let dispatched: Vec<u8> = (0..256u32)
                    .filter(|&b| dispatch[b as usize] != 0)
                    .map(|b| b as u8)
                    .collect();
                out.push_str(&format!(
                    "  dispatch: {} bytes live\n",
                    dispatched.len()
                ));
            }
        }
        out
    }
}

fn dump_member(m: &shape::Member) -> String {
    match m {
        shape::Member::Lit { kind, lit } => {
            format!("kind {kind} lit {:?}", lit.iter().collect::<String>())
        }
        shape::Member::Run { kind, run } => format!(
            "kind {kind} run [{}{}]{}",
            run.class.first().map(|c| c.to_string()).unwrap_or_default(),
            run.class.last().map(|c| c.to_string()).unwrap_or_default(),
            if run.high_continues { " +high" } else { "" },
        ),
        shape::Member::Delimited { kind, d } => {
            format!(
                "kind {kind} delimited {:?}..{:?} {}",
                d.open.iter().collect::<String>(),
                d.close.iter().collect::<String>(),
                match d.body {
                    shape::BodyScan::Plain => "plain",
                    shape::BodyScan::Dfa(_) => "dfa",
                },
            )
        }
    }
}

fn dump_arm(a: &StructuralArm) -> String {
    match a {
        StructuralArm::Lit(lit) => {
            format!("lit {:?}", lit.iter().collect::<String>())
        }
        StructuralArm::Run(r) => format!(
            "run [{}{}]{}",
            r.class.first().map(|c| c.to_string()).unwrap_or_default(),
            r.class.last().map(|c| c.to_string()).unwrap_or_default(),
            if r.high_continues { " +high" } else { "" },
        ),
        StructuralArm::Delimited(d) => format!(
            "delimited {:?}..{:?} {}",
            d.open.iter().collect::<String>(),
            d.close.iter().collect::<String>(),
            match d.body {
                shape::BodyScan::Plain => "plain",
                shape::BodyScan::Dfa(_) => "dfa",
            },
        ),
        StructuralArm::Staged(_) => "staged".to_string(),
        StructuralArm::Family(f) => {
            format!(
                "family {:?}{}",
                f.prefix.iter().collect::<String>(),
                if f.bare.is_some() { " bare" } else { "" },
            )
        }
    }
}
