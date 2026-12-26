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
use crate::shape::{
    self, BodyScan, Member, Plan, SeqPart, Stage, Staged, StructuralArm,
};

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

// ---------------------------------------------------------------------
// Scan decisions: the choices that change how fast tokens are scanned
// and must not change tokens or errors. They are made here, once per
// lexer; the emitters render them and the scan primitives take them as
// parameters, so neither holds policy. `tests/plan_forced.rs` forces
// every shape and holds tokens and errors identical.

/// How a run of one contiguous ASCII range is walked in a staged token.
///
/// The class alone can't choose. On real JSON the same `0..9` gains 7–22% at a
/// fraction, whose runs are long, and nothing at an integer, whose runs are short,
/// where it loses 3% on `random.json`. So [`decide`] goes by where the run sits: a run
/// in an optional stage gets words, a leading run keeps bytes. That was read off one
/// grammar and is labelled so in BENCHMARKS.md. No head, 2 and 8 lost or tied, so they
/// aren't shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunWalk {
    /// One byte per iteration.
    Bytes,
    /// Up to four bytes singly, then words.
    Head4,
}

impl RunWalk {
    pub const ALL: [RunWalk; 2] = [RunWalk::Bytes, RunWalk::Head4];

    pub fn name(self) -> &'static str {
        match self {
            RunWalk::Bytes => "bytes",
            RunWalk::Head4 => "head4",
        }
    }

    pub fn from_name(name: &str) -> Option<RunWalk> {
        Self::ALL.into_iter().find(|w| w.name() == name)
    }

    /// Bytes walked singly before words; `None` for a pure byte loop.
    pub fn head(self) -> Option<usize> {
        match self {
            RunWalk::Bytes => None,
            RunWalk::Head4 => Some(4),
        }
    }
}

/// Whether single-byte literals share one match arm with a kind table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SingleByteArms {
    Split,
    Merged,
}

impl SingleByteArms {
    pub fn name(self) -> &'static str {
        match self {
            SingleByteArms::Split => "split",
            SingleByteArms::Merged => "merged",
        }
    }

    pub fn from_name(name: &str) -> Option<SingleByteArms> {
        [SingleByteArms::Split, SingleByteArms::Merged]
            .into_iter()
            .find(|w| w.name() == name)
    }
}

/// How a structural run arm tests membership, one byte at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassTest {
    /// A `matches!` over the class's ranges.
    Compares,
    /// A 256-entry table.
    Table,
}

impl ClassTest {
    pub const ALL: [ClassTest; 2] = [ClassTest::Compares, ClassTest::Table];

    pub fn name(self) -> &'static str {
        match self {
            ClassTest::Compares => "compares",
            ClassTest::Table => "table",
        }
    }

    pub fn from_name(name: &str) -> Option<ClassTest> {
        ClassTest::ALL.into_iter().find(|t| t.name() == name)
    }
}

/// How a DFA body walk treats a state that loops on nearly every byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DfaSkip {
    /// Steps the table for every byte.
    Walk,
    /// Skips to the next byte that leaves the state, then steps.
    Needles,
}

impl DfaSkip {
    pub const ALL: [DfaSkip; 2] = [DfaSkip::Walk, DfaSkip::Needles];

    pub fn name(self) -> &'static str {
        match self {
            DfaSkip::Walk => "walk",
            DfaSkip::Needles => "needles",
        }
    }

    pub fn from_name(name: &str) -> Option<DfaSkip> {
        DfaSkip::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// The most bytes `scan::find_any_of` is asked to look for, as for plain bodies.
const MAX_NEEDLES: usize = 4;

/// The states of a body automaton a walk can skip through, with the bytes that
/// leave each. A state qualifies when it loops on every other byte, so skipping
/// leaves the state alone, and doesn't accept, so no accepting position is
/// passed over. Bytes map to symbols as in the baked table.
pub fn skip_states(dfa: &crate::re::Dfa<char>) -> Vec<(u32, Vec<u8>)> {
    (1..dfa.state_count() as u32)
        .filter(|&st| !dfa.is_accepting(st))
        .filter_map(|st| {
            let needles: Vec<u8> = (0..=255u8)
                .filter(|&b| dfa.step_sym(st, &(b as char)) != st)
                .take(MAX_NEEDLES + 1)
                .collect();
            (needles.len() <= MAX_NEEDLES).then_some((st, needles))
        })
        .collect()
}

/// The bytes that end a run, when they're few enough to look for instead of testing
/// every byte: a text run, whose class is nearly everything, is the case this is for.
/// A run with exclusions walks back afterwards, which needles don't change.
pub fn run_needles(run: &shape::Run) -> Option<Vec<u8>> {
    if !run.high_continues {
        return None;
    }
    let needles: Vec<u8> = (0..0x80u8)
        .filter(|&b| !run.class.contains(&(b as char)))
        .take(MAX_NEEDLES + 1)
        .collect();
    (needles.len() <= MAX_NEEDLES).then_some(needles)
}

fn family_has_skip_state(f: &shape::Family) -> bool {
    f.branches.iter().any(|b| match b {
        shape::FamilyBranch::Lit { .. } => false,
        shape::FamilyBranch::Delimited { d, .. } => {
            matches!(&d.body, BodyScan::Dfa(dfa) if !skip_states(dfa).is_empty())
        }
        shape::FamilyBranch::Nested(inner) => family_has_skip_state(inner),
    })
}

/// What a delimited body skip does before dispatching to the vector tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodySkip {
    /// Dispatches straight away.
    Dispatch,
    /// One SWAR word inline first.
    Head1,
    /// Two SWAR words inline first.
    Head2,
    /// Four SWAR words inline first.
    Head4,
}

impl BodySkip {
    pub const ALL: [BodySkip; 4] =
        [BodySkip::Dispatch, BodySkip::Head1, BodySkip::Head2, BodySkip::Head4];

    pub fn name(self) -> &'static str {
        match self {
            BodySkip::Dispatch => "dispatch",
            BodySkip::Head1 => "head1",
            BodySkip::Head2 => "head2",
            BodySkip::Head4 => "head4",
        }
    }

    pub fn from_name(name: &str) -> Option<BodySkip> {
        Self::ALL.into_iter().find(|w| w.name() == name)
    }

    /// SWAR words tried inline.
    pub fn head_words(self) -> usize {
        match self {
            BodySkip::Dispatch => 0,
            BodySkip::Head1 => 1,
            BodySkip::Head2 => 2,
            BodySkip::Head4 => 4,
        }
    }
}

/// One run in a staged token, in emission order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedRunSite {
    /// The structural arm (and token kind) this run belongs to.
    pub arm: usize,
    /// The class as one ASCII range, if it is one. Word walks need that.
    pub range: Option<(u8, u8)>,
    pub walk: RunWalk,
}

/// Every speed choice for one lexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanDecisions {
    pub staged_runs: Vec<StagedRunSite>,
    /// Kinds sharing the single-byte arm; empty when arms stay split.
    pub merged_arms: Vec<usize>,
    pub body_skip: BodySkip,
    /// Whether any member reaches `body_skip`. Without one it's never rendered,
    /// so the dump leaves it out.
    pub has_plain_body: bool,
    pub run_test: ClassTest,
    /// Whether any reachable structural arm is a run, as for `has_plain_body`.
    pub has_run_arm: bool,
    pub dfa_skip: DfaSkip,
    /// Whether any reachable DFA body has a state `dfa_skip` can act on.
    pub has_skip_state: bool,
}

/// Forced choices, from `#[plan(...)]`. They exist for testing and
/// measurement; a choice that can't apply is an error, not a no-op.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanOverrides {
    /// Every site whose class allows the walk.
    pub staged_run: Option<RunWalk>,
    /// One site by index, taking precedence over `staged_run`.
    pub staged_run_at: Vec<(usize, RunWalk)>,
    pub single_byte_arms: Option<SingleByteArms>,
    pub body_skip: Option<BodySkip>,
    pub run_test: Option<ClassTest>,
    pub dfa_skip: Option<DfaSkip>,
}

impl PlanOverrides {
    pub fn is_empty(&self) -> bool {
        *self == PlanOverrides::default()
    }
}

/// The runs of a staged token, in the order the emitter walks them, each with
/// whether it sits in an optional stage.
pub fn staged_runs_of(st: &Staged) -> Vec<(&[char], bool)> {
    let mut out: Vec<(&[char], bool)> = Vec::new();
    for stage in &st.stages {
        match stage {
            Stage::OptChar(_) => {}
            Stage::Run(cs) => out.push((cs, false)),
            Stage::FirstDigit { rest, .. } => out.push((rest, false)),
            Stage::OptSeq(parts) => {
                for part in parts {
                    if let SeqPart::Run { class, .. } = part {
                        out.push((class, true));
                    }
                }
            }
        }
    }
    out
}

/// The class as one contiguous ASCII range.
fn ascii_range(class: &[char]) -> Option<(u8, u8)> {
    let mut bs: Vec<u32> = class.iter().map(|c| *c as u32).collect();
    bs.sort_unstable();
    bs.dedup();
    let (&lo, &hi) = (bs.first()?, bs.last()?);
    (hi < 0x80 && (hi - lo) as usize + 1 == bs.len()).then_some((lo as u8, hi as u8))
}

/// Makes every speed choice for one lexer. `structural` is `None` when the
/// structural gate declined. Without overrides the result is a function of
/// the grammar alone.
pub fn decide(
    lex: &Plan,
    structural: Option<&Planned>,
    overrides: &PlanOverrides,
) -> Result<ScanDecisions, String> {
    let (arms, dispatch): (&[StructuralArm], Option<&[u8; 256]>) = match structural {
        Some(Planned::Structural { arms, dispatch }) => (arms, Some(dispatch)),
        _ => (&[], None),
    };
    let reachable = |k: usize| {
        dispatch.is_some_and(|d| d.iter().any(|&b| b == (k + 1) as u8))
    };

    let mut staged_runs = Vec::new();
    let mut single = Vec::new();
    let mut has_run_arm = false;
    let mut has_skip_state = false;
    let mut plain_body = lex.groups.iter().flat_map(|g| &g.members).any(|m| {
        matches!(m, Member::Delimited { d, .. } if matches!(d.body, BodyScan::Plain))
    });
    for (k, arm) in arms.iter().enumerate() {
        if !reachable(k) {
            continue;
        }
        match arm {
            StructuralArm::Staged(st) => {
                staged_runs.extend(staged_runs_of(st).into_iter().map(|(class, optional)| {
                    let range = ascii_range(class);
                    let words = optional && range.is_some();
                    StagedRunSite {
                        arm: k,
                        range,
                        walk: if words { RunWalk::Head4 } else { RunWalk::Bytes },
                    }
                }));
            }
            StructuralArm::Lit(l) if l.len() == 1 => single.push(k),
            StructuralArm::Run(_) => has_run_arm = true,
            StructuralArm::Delimited(shape::Delimited { body: BodyScan::Dfa(dfa), .. }) => {
                has_skip_state |= !skip_states(dfa).is_empty();
            }
            StructuralArm::Family(f) => has_skip_state |= family_has_skip_state(f),
            StructuralArm::Delimited(d) if matches!(d.body, BodyScan::Plain) => {
                plain_body = true;
            }
            _ => {}
        }
    }

    if let Some(walk) = overrides.staged_run {
        let mut applied = false;
        for site in &mut staged_runs {
            if walk == RunWalk::Bytes || site.range.is_some() {
                site.walk = walk;
                applied = true;
            }
        }
        if !applied {
            return Err(format!(
                "`staged_run = {}` applies to nothing: this lexer has no staged run with a contiguous ASCII class",
                walk.name(),
            ));
        }
    }
    for &(at, walk) in &overrides.staged_run_at {
        let count = staged_runs.len();
        let Some(site) = staged_runs.get_mut(at) else {
            return Err(format!(
                "`staged_run({at})` is out of range: this lexer has {count} staged runs",
            ));
        };
        if walk != RunWalk::Bytes && site.range.is_none() {
            return Err(format!(
                "`staged_run({at}) = {}` can't apply: that run's class isn't one contiguous ASCII range",
                walk.name(),
            ));
        }
        site.walk = walk;
    }

    let merged_arms = match overrides.single_byte_arms {
        None if single.len() >= 2 => single,
        None | Some(SingleByteArms::Split) => {
            if overrides.single_byte_arms.is_some() && single.len() < 2 {
                return Err(format!(
                    "`single_byte_arms = split` changes nothing: this lexer has {} single-byte literals in its structural scan",
                    single.len(),
                ));
            }
            Vec::new()
        }
        Some(SingleByteArms::Merged) => {
            if single.len() < 2 {
                return Err(format!(
                    "`single_byte_arms = merged` can't apply: this lexer has {} single-byte literals in its structural scan",
                    single.len(),
                ));
            }
            single
        }
    };

    if overrides.body_skip.is_some() && !plain_body {
        return Err(
            "`body_skip` applies to nothing: this lexer has no plain delimited body".into(),
        );
    }

    if overrides.run_test.is_some() && !has_run_arm {
        return Err("`run_test` applies to nothing: this lexer has no structural run arm".into());
    }

    if overrides.dfa_skip.is_some() && !has_skip_state {
        return Err("`dfa_skip` applies to nothing: no DFA body has a state to skip through".into());
    }

    Ok(ScanDecisions {
        staged_runs,
        merged_arms,
        body_skip: overrides.body_skip.unwrap_or(BodySkip::Head2),
        has_plain_body: plain_body,
        run_test: overrides.run_test.unwrap_or(ClassTest::Table),
        has_run_arm,
        dfa_skip: overrides.dfa_skip.unwrap_or(DfaSkip::Needles),
        has_skip_state,
    })
}

impl ScanDecisions {
    /// The decisions as text, for `PARSO_DUMP` and the goldens.
    pub fn dump(&self) -> String {
        let mut out = String::from("decisions:\n");
        if self.has_plain_body {
            out.push_str(&format!("  body_skip {}\n", self.body_skip.name()));
        }
        if self.has_run_arm {
            out.push_str(&format!("  run_test {}\n", self.run_test.name()));
        }
        if self.has_skip_state {
            out.push_str(&format!("  dfa_skip {}\n", self.dfa_skip.name()));
        }
        if self.merged_arms.is_empty() {
            out.push_str("  single_byte_arms split\n");
        } else {
            let kinds: Vec<String> =
                self.merged_arms.iter().map(|k| k.to_string()).collect();
            out.push_str(&format!(
                "  single_byte_arms merged [{}]\n",
                kinds.join(" "),
            ));
        }
        for (i, site) in self.staged_runs.iter().enumerate() {
            let class = site.range.map_or("mixed".to_string(), |(lo, hi)| {
                format!("{}..{}", lo as char, hi as char)
            });
            out.push_str(&format!(
                "  staged_run {i} kind {} class {class} {}\n",
                site.arm,
                site.walk.name(),
            ));
        }
        out
    }
}

#[cfg(test)]
mod decision_tests {
    use super::*;

    fn number_and_punct() -> Vec<Re<char>> {
        let digit = || Re::set('0'..='9');
        let number = Re::sym('-')
            .opt()
            .concat(Re::sym('0').union(Re::set('1'..='9').concat(digit().star())))
            .concat(Re::sym('.').concat(digit().plus()).opt());
        vec![number, Re::sym(','), Re::sym(':')]
    }

    fn plans(regexes: &[Re<char>]) -> (Plan, Option<Planned>) {
        let Some(Planned::Groups(lex)) = plan(regexes, b" ", Mode::Lex) else {
            panic!("lex always plans")
        };
        (lex, plan(regexes, b" ", Mode::Structural))
    }

    fn with(o: PlanOverrides) -> Result<ScanDecisions, String> {
        let (lex, st) = plans(&number_and_punct());
        decide(&lex, st.as_ref(), &o)
    }

    #[test]
    fn the_default_walks_words_only_in_an_optional_stage() {
        let d = with(PlanOverrides::default()).unwrap();
        assert_eq!(d.staged_runs.len(), 2);
        assert_eq!(d.staged_runs[0].walk, RunWalk::Bytes);
        assert_eq!(d.staged_runs[1].walk, RunWalk::Head4);
        assert_eq!(d.staged_runs[0].range, Some((b'0', b'9')));
        assert_eq!(d.merged_arms, vec![1, 2]);
        assert_eq!(d.body_skip, BodySkip::Head2);
    }

    #[test]
    fn a_site_override_beats_the_general_one() {
        let d = with(PlanOverrides {
            staged_run: Some(RunWalk::Head4),
            staged_run_at: vec![(1, RunWalk::Bytes)],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(d.staged_runs[0].walk, RunWalk::Head4);
        assert_eq!(d.staged_runs[1].walk, RunWalk::Bytes);
    }

    #[test]
    fn choices_that_cant_apply_are_errors() {
        let e = with(PlanOverrides {
            staged_run_at: vec![(9, RunWalk::Head4)],
            ..Default::default()
        })
        .unwrap_err();
        assert!(e.contains("out of range"), "{e}");
        let e = with(PlanOverrides {
            body_skip: Some(BodySkip::Head1),
            ..Default::default()
        })
        .unwrap_err();
        assert!(e.contains("no plain delimited body"), "{e}");
        let e = with(PlanOverrides {
            run_test: Some(ClassTest::Table),
            ..Default::default()
        })
        .unwrap_err();
        assert!(e.contains("no structural run arm"), "{e}");

        let one_lit = vec![Re::set('a'..='z').plus(), Re::sym(',')];
        let (lex, st) = plans(&one_lit);
        for arms in [SingleByteArms::Split, SingleByteArms::Merged] {
            let e = decide(
                &lex,
                st.as_ref(),
                &PlanOverrides { single_byte_arms: Some(arms), ..Default::default() },
            )
            .unwrap_err();
            assert!(e.contains("single-byte literals"), "{e}");
        }
        let literals = vec![Re::sym(','), Re::sym(':')];
        let (lex, st) = plans(&literals);
        let e = decide(
            &lex,
            st.as_ref(),
            &PlanOverrides { staged_run: Some(RunWalk::Head4), ..Default::default() },
        )
        .unwrap_err();
        assert!(e.contains("no staged run"), "{e}");
    }

    #[test]
    fn skip_states_are_the_ones_a_skip_cant_change() {
        let close = || Re::sym('"');
        let body = Re::not_set(['"', '<', '&', '>']).star().concat(close());
        let dfa = body.compile_dfa().unwrap();
        assert_eq!(skip_states(&dfa), vec![(dfa.start(), vec![b'"', b'&', b'<', b'>'])]);

        // Passing over positions here would lose the longest match.
        let accepting = Re::not_set(['b']).star().compile_dfa().unwrap();
        assert!(accepting.is_accepting(accepting.start()));
        assert_eq!(skip_states(&accepting), vec![]);

        // High bytes leave this state, so the ASCII needles aren't all of them.
        let ascii = (0..=0x7fu8).map(|b| b as char).filter(|&c| c != '"');
        let dfa = Re::set(ascii).star().concat(close()).compile_dfa().unwrap();
        assert_eq!(skip_states(&dfa), vec![]);

        // Too many ways out.
        let dfa = Re::not_set(['"', 'a', 'b', 'c', 'd']).star().concat(close()).compile_dfa().unwrap();
        assert_eq!(skip_states(&dfa), vec![]);
    }

    #[test]
    fn a_mixed_class_refuses_word_walks() {
        assert_eq!(ascii_range(&['a', 'b', 'c']), Some((b'a', b'c')));
        assert_eq!(ascii_range(&['c', 'a', 'b', 'a']), Some((b'a', b'c')));
        assert_eq!(ascii_range(&['a', 'c']), None);
        assert_eq!(ascii_range(&['a', 'é']), None);
        assert_eq!(ascii_range(&[]), None);
    }

    #[test]
    fn names_round_trip() {
        for w in RunWalk::ALL {
            assert_eq!(RunWalk::from_name(w.name()), Some(w));
        }
        for b in BodySkip::ALL {
            assert_eq!(BodySkip::from_name(b.name()), Some(b));
        }
        assert_eq!(RunWalk::from_name("fast"), None);
    }
}
