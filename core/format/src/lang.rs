//! A leaf's language as a constant, and the disjointness check with a
//! witness that runs in const evaluation.
//!
//! A language of byte strings is held as a byte DFA in [`Lang`]: the
//! classes of the bytes, the transitions, the accepting states, all
//! `&'static` data, so a constant can hold one and a constant can walk
//! two of them together, [`shared`] looking for the shortest text both
//! read. The refusal that comes out of [`refusal`] is a [`Message`]:
//! text built in a fixed buffer, without a heap, so a `panic!` in a
//! `const` item can say it, with the witness in quotes.
//!
//! [`told_apart`] folds the languages into the second stage of the
//! untagged order check — a pair of variants told apart by what they
//! read — beside the kinds the first stage holds it by, as a [`Told`]
//! a derive's named const holds and its `read` matches on.

use vstd::prelude::*;

const ONE_CLASS: [u8; 256] = [0; 256];

impl Lang {
    /// Every text: what a `FromStr` type, a `String`, is said to read.
    pub const ANY: Lang = Lang { classes: &ONE_CLASS, trans: &[0, 1], width: 1, accept: &[false, true], exact: false };

    /// Whether the language holds `text`: an alias, a unit variant's name.
    pub const fn has(&self, text: &str) -> bool {
        self.has_bytes(text.as_bytes())
    }
}

verus! {

/// A language of byte strings as a DFA a const can hold: a superset of
/// what the leaf reads (`exact` where it is that language and no more).
/// State 0 is dead, 1 the start.
#[derive(Clone, Copy)]
pub struct Lang {
    /// The class of each byte: bytes of one class go the same way from
    /// every state.
    pub classes: &'static [u8; 256],
    /// `[state * width + class]`.
    pub trans: &'static [u16],
    pub width: usize,
    pub accept: &'static [bool],
    pub exact: bool,
}

impl Lang {

    pub open spec fn wf(&self) -> bool {
        self.width > 0
            && self.width <= 256
            && self.accept@.len() >= 2
            && self.accept@.len() <= u16::MAX as int
            && self.trans@.len() == self.accept@.len() * self.width
            && self.trans@.len() <= usize::MAX
            && !self.accept@[0]
            && (forall|b: int| 0 <= b < 256 ==> (self.classes@[b] as int) < self.width)
            && (forall|i: int| 0 <= i < self.trans@.len() ==> (self.trans@[i] as int) < self.accept@.len())
            && (forall|c: int| 0 <= c < self.width ==> self.trans@[c] == 0)
    }

    pub open spec fn step_spec(&self, state: int, byte: u8) -> int {
        self.trans@[state * self.width + self.classes@[byte as int] as int] as int
    }

    pub open spec fn run_from(&self, state: int, word: Seq<u8>) -> int
        decreases word.len(),
    {
        if word.len() == 0 {
            state
        } else {
            self.run_from(self.step_spec(state, word[0]), word.subrange(1, word.len() as int))
        }
    }

    pub open spec fn accepts(&self, word: Seq<u8>) -> bool {
        self.accept@[self.run_from(1, word)]
    }

    pub proof fn lemma_step_in_bounds(&self, state: int, byte: u8)
        requires
            self.wf(),
            0 <= state < self.accept@.len(),
        ensures
            0 <= state * self.width + (self.classes@[byte as int] as int) < self.trans@.len(),
            0 <= self.step_spec(state, byte) < self.accept@.len(),
    {
        let c = self.classes@[byte as int] as int;
        assert(0 <= c < self.width);
        assert(state * self.width + self.width <= self.accept@.len() * self.width) by (nonlinear_arith)
            requires
                0 <= state < self.accept@.len(),
                self.width > 0;
    }

    pub proof fn lemma_run_from_snoc(&self, state: int, word: Seq<u8>, byte: u8)
        requires
            self.wf(),
            0 <= state < self.accept@.len(),
        ensures
            self.run_from(state, word.push(byte)) == self.step_spec(self.run_from(state, word), byte),
        decreases word.len(),
    {
        if word.len() == 0 {
            let s = word.push(byte);
            assert(s.len() == 1);
            assert(s[0] == byte);
            assert(s.subrange(1, 1) =~= Seq::<u8>::empty());
            assert(self.run_from(self.step_spec(state, byte), Seq::<u8>::empty()) == self.step_spec(state, byte));
        } else {
            self.lemma_step_in_bounds(state, word[0]);
            let next = self.step_spec(state, word[0]);
            assert(word.push(byte)[0] == word[0]);
            assert(word.push(byte).subrange(1, word.push(byte).len() as int) =~= word.subrange(1, word.len() as int).push(byte));
            self.lemma_run_from_snoc(next, word.subrange(1, word.len() as int), byte);
        }
    }

    pub proof fn lemma_dead_stays_dead(&self, word: Seq<u8>)
        requires
            self.wf(),
        ensures
            self.run_from(0, word) == 0,
        decreases word.len(),
    {
        if word.len() > 0 {
            let c = self.classes@[word[0] as int] as int;
            assert(0 <= c < self.width);
            assert(self.step_spec(0, word[0]) == 0);
            self.lemma_dead_stays_dead(word.subrange(1, word.len() as int));
        }
    }

    pub proof fn lemma_run_from_concat(&self, state: int, u: Seq<u8>, v: Seq<u8>)
        requires
            self.wf(),
            0 <= state < self.accept@.len(),
        ensures
            self.run_from(state, u + v) == self.run_from(self.run_from(state, u), v),
        decreases u.len(),
    {
        if u.len() == 0 {
            assert(u + v =~= v);
        } else {
            self.lemma_step_in_bounds(state, u[0]);
            let next = self.step_spec(state, u[0]);
            assert((u + v)[0] == u[0]);
            assert((u + v).subrange(1, (u + v).len() as int) =~= u.subrange(1, u.len() as int) + v);
            self.lemma_run_from_concat(next, u.subrange(1, u.len() as int), v);
        }
    }

    pub const fn states(&self) -> (n: usize)
        ensures
            n == self.accept@.len(),
        no_unwind
    {
        self.accept.len()
    }

    const fn step(&self, state: usize, byte: u8) -> (next: usize)
        requires
            self.wf(),
            state < self.accept@.len(),
        ensures
            next == self.step_spec(state as int, byte),
            next < self.accept@.len(),
        no_unwind
    {
        proof {
            self.lemma_step_in_bounds(state as int, byte);
        }
        self.trans[state * self.width + self.classes[byte as usize] as usize] as usize
    }

    pub const fn has_bytes(&self, bytes: &[u8]) -> (ok: bool)
        requires
            self.wf(),
        ensures
            ok == self.accepts(bytes@),
        no_unwind
    {
        let (mut state, mut i) = (1, 0);
        while i < bytes.len() && state != 0
            invariant
                self.wf(),
                0 <= i <= bytes@.len(),
                state < self.accept@.len(),
                state == self.run_from(1, bytes@.subrange(0, i as int)),
            decreases bytes@.len() - i,
        {
            let b = bytes[i];
            proof {
                assert(bytes@.subrange(0, i + 1) =~= bytes@.subrange(0, i as int).push(b));
                self.lemma_run_from_snoc(1, bytes@.subrange(0, i as int), b);
            }
            state = self.step(state, b);
            i += 1;
        }
        proof {
            if i == bytes.len() {
                assert(bytes@.subrange(0, i as int) =~= bytes@);
            } else {
                let u = bytes@.subrange(0, i as int);
                let v = bytes@.subrange(i as int, bytes@.len() as int);
                assert(bytes@ =~= u + v);
                self.lemma_run_from_concat(1, u, v);
                self.lemma_dead_stays_dead(v);
            }
        }
        self.accept[state]
    }
}

/// The most of a witness that is shown.
pub const SHOWN: usize = 48;

/// A text two languages share, the shortest: at most [`SHOWN`] bytes of
/// it kept, `len` its whole length.
#[derive(Clone, Copy)]
pub struct Witness {
    /// The first bytes of the text, the rest cut off.
    pub bytes: [u8; SHOWN],
    /// The whole length of the text.
    pub len: usize,
}

pub enum Verdict {
    Disjoint,
    Shared(Witness),
    /// The product has more pairs of states than [`CAP`]: not decided.
    TooLarge,
}

/// The most pairs of states [`shared`] reaches: two languages whose
/// product has more are not compared, [`Verdict::TooLarge`] said of
/// them (`a.states() * b.states()` is always enough).
pub const CAP: usize = 16_384;

spec fn expanded_below(
    a: &Lang,
    b: &Lang,
    sb: int,
    from: &[u32; CAP],
    dist_of: Seq<nat>,
    limit: nat,
) -> bool {
    forall|p: int, byte: u8| #![trigger from@[p], a.step_spec(p / sb, byte)] 0 <= p < CAP && from@[p] != 0 && dist_of[p] < limit ==> {
        let sa_ = p / sb;
        let sb_ = p % sb;
        0 < sa_ && sa_ < a.accept@.len() && 0 < sb_ && sb_ < sb && {
            let ta = a.step_spec(sa_, byte);
            let tb = b.step_spec(sb_, byte);
            (ta != 0 && tb != 0) ==> (
                ta * sb + tb < CAP
                    && from@[ta * sb + tb] != 0
                    && dist_of[ta * sb + tb] <= dist_of[p] + 1
            )
        }
    }
}

proof fn lemma_prefix_reached(
    a: &Lang,
    b: &Lang,
    sb: int,
    from: &[u32; CAP],
    dist_of: Seq<nat>,
    limit: nat,
    w: Seq<u8>,
    k: int,
)
    requires
        a.wf(),
        b.wf(),
        sb == b.accept@.len(),
        sb + 1 < CAP,
        from@[sb + 1] != 0,
        dist_of.len() == CAP,
        dist_of[sb + 1] == 0,
        expanded_below(a, b, sb, from, dist_of, limit),
        0 <= k <= w.len(),
        w.len() <= limit,
        a.accepts(w) && b.accepts(w),
    ensures
        ({
            let cur_a = a.run_from(1, w.subrange(0, k));
            let cur_b = b.run_from(1, w.subrange(0, k));
            0 < cur_a < a.accept@.len()
                && 0 < cur_b < sb
                && cur_a * sb + cur_b < CAP
                && from@[cur_a * sb + cur_b] != 0
                && dist_of[cur_a * sb + cur_b] <= k
        }),
    decreases k,
{
    if k == 0 {
        assert(w.subrange(0, 0) =~= Seq::<u8>::empty());
        assert(a.run_from(1, Seq::<u8>::empty()) == 1);
        assert(b.run_from(1, Seq::<u8>::empty()) == 1);
        assert(1 * sb + 1 == sb + 1);
    } else {
        lemma_prefix_reached(a, b, sb, from, dist_of, limit, w, k - 1);
        let prev_a = a.run_from(1, w.subrange(0, k - 1));
        let prev_b = b.run_from(1, w.subrange(0, k - 1));
        let p = prev_a * sb + prev_b;
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(p, sb, prev_a, prev_b);
        let byte = w[k - 1];
        a.lemma_step_in_bounds(prev_a, byte);
        b.lemma_step_in_bounds(prev_b, byte);
        assert(w.subrange(0, k) =~= w.subrange(0, k - 1).push(byte));
        a.lemma_run_from_snoc(1, w.subrange(0, k - 1), byte);
        b.lemma_run_from_snoc(1, w.subrange(0, k - 1), byte);
        let ta = a.step_spec(prev_a, byte);
        let tb = b.step_spec(prev_b, byte);
        assert(a.step_spec(p / sb, byte) == ta);
        assert(0 <= p < CAP && from@[p] != 0 && dist_of[p] < limit);
        if ta == 0 {
            let u = w.subrange(0, k);
            let v = w.subrange(k, w.len() as int);
            assert(w =~= u + v);
            a.lemma_run_from_concat(1, u, v);
            a.lemma_dead_stays_dead(v);
            assert(false);
        }
        if tb == 0 {
            let u = w.subrange(0, k);
            let v = w.subrange(k, w.len() as int);
            assert(w =~= u + v);
            b.lemma_run_from_concat(1, u, v);
            b.lemma_dead_stays_dead(v);
            assert(false);
        }
    }
}

proof fn lemma_no_shorter_accept(
    a: &Lang,
    b: &Lang,
    sb: int,
    from: &[u32; CAP],
    dist_of: Seq<nat>,
    limit: nat,
    w: Seq<u8>,
)
    requires
        a.wf(),
        b.wf(),
        sb == b.accept@.len(),
        sb + 1 < CAP,
        from@[sb + 1] != 0,
        dist_of.len() == CAP,
        dist_of[sb + 1] == 0,
        forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 && dist_of[p] < limit ==>
            !a.accept@[p / sb] || !b.accept@[p % sb],
        expanded_below(a, b, sb, from, dist_of, limit),
        w.len() < limit,
    ensures
        !(a.accepts(w) && b.accepts(w)),
{
    if a.accepts(w) && b.accepts(w) {
        lemma_prefix_reached(a, b, sb, from, dist_of, limit, w, w.len() as int);
        assert(w.subrange(0, w.len() as int) =~= w);
        let cur_a = a.run_from(1, w);
        let cur_b = b.run_from(1, w);
        let p = cur_a * sb + cur_b;
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(p, sb, cur_a, cur_b);
        assert(!a.accept@[cur_a] || !b.accept@[cur_b]);
    }
}

#[inline(always)]
#[verifier::external_body]
const fn zero_u8<const N: usize>() -> (arr: [u8; N])
    ensures
        forall|i: int| 0 <= i < N ==> arr@[i] == 0,
    no_unwind
{
    [0u8; N]
}

#[inline(always)]
#[verifier::external_body]
const fn zero_u32<const N: usize>() -> (arr: [u32; N])
    ensures
        forall|i: int| 0 <= i < N ==> arr@[i] == 0,
    no_unwind
{
    [0u32; N]
}

#[inline(always)]
#[verifier::external_body]
const fn false_matrix_256() -> (arr: [[bool; 256]; 256])
    ensures
        forall|i: int, j: int| 0 <= i < 256 && 0 <= j < 256 ==> !arr@[i]@[j],
    no_unwind
{
    [[false; 256]; 256]
}

const fn class_reps(a: &Lang, b: &Lang) -> (res: ([u8; 256], usize, Ghost<Seq<int>>))
    requires
        a.wf(),
        b.wf(),
    ensures
        res.1 <= 256,
        res.2@.len() == 256,
        forall|b0: int| 0 <= b0 < 256 ==> {
            let r = #[trigger] res.2@[b0];
            0 <= r < res.1
                && a.classes@[res.0@[r] as int] == a.classes@[b0]
                && b.classes@[res.0@[r] as int] == b.classes@[b0]
        },
    no_unwind
{
    let mut reps = zero_u8::<256>();
    let mut n_reps: usize = 0;
    let mut seen_class = false_matrix_256();
    let ghost mut rep_idx: Map<(int, int), int> = Map::empty();
    let mut pass: usize = 0;
    while pass < 2
        invariant
            a.wf(),
            b.wf(),
            0 <= pass <= 2,
            pass == 0 ==> n_reps == 0,
            pass == 1 ==> n_reps <= 95,
            n_reps <= 256,
            forall|ca: int, cb: int|
                0 <= ca < 256 && 0 <= cb < 256 && #[trigger] seen_class@[ca]@[cb] ==> {
                    let r = rep_idx[(ca, cb)];
                    rep_idx.dom().contains((ca, cb))
                        && 0 <= r < n_reps
                        && a.classes@[reps@[r] as int] as int == ca
                        && b.classes@[reps@[r] as int] as int == cb
                },
            pass >= 1 ==> forall|byte: int|
                0 <= byte < 256 && (byte >= 0x20 && byte < 0x7f) ==>
                    seen_class@[a.classes@[byte] as int]@[#[trigger] b.classes@[byte] as int],
            pass == 2 ==> forall|byte: int|
                0 <= byte < 256 ==>
                    seen_class@[a.classes@[byte] as int]@[#[trigger] b.classes@[byte] as int],
        decreases 2 - pass,
    {
        let mut byte: usize = 0;
        while byte < 256
            invariant
                a.wf(),
                b.wf(),
                0 <= pass < 2,
                0 <= byte <= 256,
                pass == 0 ==> n_reps <= if byte <= 0x20 { 0 } else if byte <= 0x7f { byte - 0x20 } else { 95 },
                pass == 1 ==> n_reps <= 95 + if byte <= 0x20 { byte as int } else if byte <= 0x7f { 0x20int } else { byte as int - 95 },
                n_reps <= 256,
                forall|ca: int, cb: int|
                    0 <= ca < 256 && 0 <= cb < 256 && #[trigger] seen_class@[ca]@[cb] ==> {
                        let r = rep_idx[(ca, cb)];
                        rep_idx.dom().contains((ca, cb))
                            && 0 <= r < n_reps
                            && a.classes@[reps@[r] as int] as int == ca
                            && b.classes@[reps@[r] as int] as int == cb
                    },
                pass == 1 ==> forall|b0: int|
                    0 <= b0 < 256 && (b0 >= 0x20 && b0 < 0x7f) ==>
                        seen_class@[a.classes@[b0] as int]@[#[trigger] b.classes@[b0] as int],
                forall|b0: int|
                    0 <= b0 < byte && ((b0 >= 0x20 && b0 < 0x7f) == (pass == 0)) ==>
                        seen_class@[a.classes@[b0] as int]@[#[trigger] b.classes@[b0] as int],
            decreases 256 - byte,
        {
            let printable = byte >= 0x20 && byte < 0x7f;
            if printable == (pass == 0) {
                let (ca, cb) = (a.classes[byte] as usize, b.classes[byte] as usize);
                if !seen_class[ca][cb] {
                    seen_class[ca][cb] = true;
                    reps[n_reps] = byte as u8;
                    proof {
                        rep_idx = rep_idx.insert((ca as int, cb as int), n_reps as int);
                    }
                    n_reps += 1;
                }
            }
            byte += 1;
        }
        pass += 1;
    }
    let ghost rep_for: Seq<int> = Seq::new(256nat, |b0: int| rep_idx[(a.classes@[b0] as int, b.classes@[b0] as int)]);
    (reps, n_reps, Ghost(rep_for))
}

const fn reconstruct_witness(
    from: &[u32; CAP],
    by: &[u8; CAP],
    start: usize,
    found: usize,
    Ghost(word_of): Ghost<Seq<Seq<u8>>>,
    Ghost(dist_of): Ghost<Seq<nat>>,
) -> (wit: Witness)
    requires
        start < CAP,
        found < CAP,
        from@[start as int] != 0,
        from@[found as int] != 0,
        word_of.len() == CAP,
        dist_of.len() == CAP,
        dist_of[start as int] == 0,
        word_of[start as int] == Seq::<u8>::empty(),
        dist_of[found as int] < CAP,
        word_of[found as int].len() == dist_of[found as int],
        parent_ok(from@, by@, word_of, dist_of, start as int),
    ensures
        wit.len == word_of[found as int].len(),
        forall|i: int| 0 <= i < wit.len && i < SHOWN ==> wit.bytes@[i] == word_of[found as int][i],
    no_unwind
{
    proof {
        reveal(parent_ok);
    }
    let mut len: usize = 0;
    let mut at = found;
    while at != start
        invariant
            start < CAP,
            found < CAP,
            at < CAP,
            from@[at as int] != 0,
            dist_of.len() == CAP,
            dist_of[start as int] == 0,
            dist_of[found as int] < CAP,
            len + dist_of[at as int] == dist_of[found as int],
            forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 && p != start as int ==> {
                let prev = from@[p] as int - 1;
                0 <= prev < CAP
                    && from@[prev] != 0
                    && dist_of[prev] + 1 == dist_of[p]
                    && word_of[p] == word_of[prev].push(by@[p])
            },
        decreases dist_of[at as int],
    {
        len += 1;
        at = from[at] as usize - 1;
    }
    let mut bytes = zero_u8::<SHOWN>();
    let (mut at, mut i) = (found, len);
    while at != start
        invariant
            start < CAP,
            found < CAP,
            at < CAP,
            from@[at as int] != 0,
            word_of.len() == CAP,
            dist_of.len() == CAP,
            len == dist_of[found as int],
            word_of[found as int].len() == len,
            i <= len,
            i == dist_of[at as int],
            word_of[at as int] =~= word_of[found as int].subrange(0, i as int),
            forall|j: int| i <= j < len && j < SHOWN ==> bytes@[j] == word_of[found as int][j],
            forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 && p != start as int ==> {
                let prev = from@[p] as int - 1;
                0 <= prev < CAP
                    && from@[prev] != 0
                    && dist_of[prev] + 1 == dist_of[p]
                    && word_of[p] == word_of[prev].push(by@[p])
            },
        decreases i,
    {
        let prev = from[at] as usize - 1;
        i -= 1;
        proof {
            assert(word_of[at as int] == word_of[prev as int].push(by@[at as int]));
            assert(word_of[at as int].len() == i + 1);
            assert(word_of[at as int][i as int] == by@[at as int]);
            assert(word_of[found as int][i as int] == word_of[at as int][i as int]);
            assert(word_of[prev as int] =~= word_of[found as int].subrange(0, i as int));
        }
        if i < SHOWN {
            bytes[i] = by[at];
        }
        at = prev;
    }
    Witness { bytes, len }
}

/// The shortest text both languages hold, by a breadth-first walk of the
/// pairs of states; [`CAP`] bounds the pairs reached. No heap: three
/// arrays of [`CAP`].
#[verifier::opaque]
spec fn parent_ok(
    from: Seq<u32>,
    by: Seq<u8>,
    word_of: Seq<Seq<u8>>,
    dist_of: Seq<nat>,
    start: int,
) -> bool {
    forall|p: int| 0 <= p < CAP && #[trigger] from[p] != 0 && p != start ==> {
        let prev = from[p] as int - 1;
        0 <= prev < CAP
            && from[prev] != 0
            && dist_of[prev] + 1 == dist_of[p]
            && word_of[p] == word_of[prev].push(by[p])
    }
}

proof fn lemma_parent_ok_init(
    from: Seq<u32>,
    by: Seq<u8>,
    word_of: Seq<Seq<u8>>,
    dist_of: Seq<nat>,
    start: int,
)
    requires
        from.len() == CAP,
        0 <= start < CAP,
        forall|p: int| 0 <= p < CAP && p != start ==> from[p] == 0,
    ensures
        parent_ok(from, by, word_of, dist_of, start),
{
    reveal(parent_ok);
}

proof fn lemma_parent_ok_update(
    from: Seq<u32>,
    by: Seq<u8>,
    word_of: Seq<Seq<u8>>,
    dist_of: Seq<nat>,
    start: int,
    pair: int,
    next: int,
    byte: u8,
)
    requires
        parent_ok(from, by, word_of, dist_of, start),
        from.len() == CAP,
        by.len() == CAP,
        word_of.len() == CAP,
        dist_of.len() == CAP,
        0 <= start < CAP,
        0 <= pair < CAP,
        0 <= next < CAP,
        next != start,
        from[pair] != 0,
        from[next] == 0,
    ensures
        parent_ok(
            from.update(next, (pair + 1) as u32),
            by.update(next, byte),
            word_of.update(next, word_of[pair].push(byte)),
            dist_of.update(next, dist_of[pair] + 1),
            start,
        ),
{
    reveal(parent_ok);
}

#[verifier::rlimit(40)]
pub const fn shared(a: &Lang, b: &Lang) -> (v: Verdict)
    requires
        a.wf(),
        b.wf(),
    ensures
        match v {
            Verdict::Disjoint => forall|w: Seq<u8>| !(a.accepts(w) && b.accepts(w)),
            Verdict::Shared(wit) => exists|w: Seq<u8>|
                a.accepts(w)
                    && b.accepts(w)
                    && w.len() == wit.len
                    && (forall|i: int| 0 <= i < wit.len && i < SHOWN ==> wit.bytes@[i] == w[i])
                    && (forall|w2: Seq<u8>| (a.accepts(w2) && b.accepts(w2)) ==> w.len() <= w2.len()),
            Verdict::TooLarge => true,
        },
    no_unwind
{
    let (reps, n_reps, Ghost(rep_for)) = class_reps(a, b);
    let sb = b.states();
    // `from[pair]` is the pair it was reached from and one, 0 unreached.
    let mut from = zero_u32::<CAP>();
    let mut by = zero_u8::<CAP>();
    let mut queue = zero_u32::<CAP>();
    let (mut head, mut tail): (usize, usize) = (0, 0);
    let start = sb + 1;
    if start >= CAP {
        return Verdict::TooLarge;
    }
    from[start] = start as u32 + 1;
    queue[tail] = start as u32;
    tail += 1;

    let ghost mut word_of: Seq<Seq<u8>> = Seq::new(CAP as nat, |_i: int| Seq::<u8>::empty());
    let ghost mut dist_of: Seq<nat> = Seq::new(CAP as nat, |_i: int| 0nat);
    let ghost mut qpos: Seq<int> = Seq::new(CAP as nat, |_i: int| 0int);
    let ghost mut cur_dist: nat = 0;
    let ghost mut split: int = 1;

    let mut found = if a.accept[1] && b.accept[1] { start } else { usize::MAX };
    let ghost mut found_dist: nat = 0;

    proof {
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(start as int, sb as int, 1, 1);
        lemma_parent_ok_init(from@, by@, word_of, dist_of, start as int);
    }

    while head < tail && found == usize::MAX
        invariant
            a.wf(),
            b.wf(),
            sb == b.accept@.len(),
            start == sb + 1,
            start < CAP,
            n_reps <= 256,
            rep_for.len() == 256,
            forall|b0: int| 0 <= b0 < 256 ==> {
                let r = #[trigger] rep_for[b0];
                0 <= r < n_reps
                    && a.classes@[reps@[r] as int] == a.classes@[b0]
                    && b.classes@[reps@[r] as int] == b.classes@[b0]
            },
            0 <= head <= split <= tail <= CAP,
            head == 0 ==> cur_dist == 0,
            head > 0 ==> cur_dist < head,
            from@[start as int] == start + 1,
            word_of.len() == CAP,
            dist_of.len() == CAP,
            qpos.len() == CAP,
            word_of[start as int] == Seq::<u8>::empty(),
            dist_of[start as int] == 0,
            parent_ok(from@, by@, word_of, dist_of, start as int),
            forall|i: int| 0 <= i < tail ==> (#[trigger] queue@[i] as int) < CAP && from@[queue@[i] as int] != 0,
            forall|i: int| head <= i < split ==> dist_of[#[trigger] queue@[i] as int] == cur_dist,
            forall|i: int| split <= i < tail ==> dist_of[#[trigger] queue@[i] as int] == cur_dist + 1,
            forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 ==> {
                let sa_ = p / (sb as int);
                let sb_ = p % (sb as int);
                0 < sa_ < a.accept@.len()
                    && 0 < sb_ < sb
                    && a.run_from(1, word_of[p]) == sa_
                    && b.run_from(1, word_of[p]) == sb_
                    && word_of[p].len() == dist_of[p]
                    && dist_of[p] <= cur_dist + 1
                    && dist_of[p] < CAP
            },
            forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 && p != found as int ==>
                (!a.accept@[p / (sb as int)] || !b.accept@[p % (sb as int)])
                && 0 <= qpos[p] < tail && queue@[qpos[p]] as int == p,
            forall|i: int, byte: u8| #![trigger queue@[i], a.step_spec(queue@[i] as int / (sb as int), byte)] 0 <= i < (if found == usize::MAX { head as int } else { head as int - 1 }) ==> {
                let p = queue@[i] as int;
                let sa_ = p / (sb as int);
                let sb_ = p % (sb as int);
                let ta = a.step_spec(sa_, byte);
                let tb = b.step_spec(sb_, byte);
                (ta != 0 && tb != 0) ==> (
                    ta * sb + tb < CAP
                        && from@[ta * sb + tb] != 0
                        && dist_of[ta * sb + tb] <= dist_of[p] + 1
                )
            },
            found != usize::MAX ==> (
                found < CAP
                    && from@[found as int] != 0
                    && a.accept@[found as int / (sb as int)]
                    && b.accept@[found as int % (sb as int)]
                    && dist_of[found as int] == found_dist
                    && (found_dist == 0 || (head > 0 && dist_of[queue@[head - 1] as int] == cur_dist && found_dist == cur_dist + 1))
            ),
        decreases CAP - head,
    {
        proof {
            if head == split {
                cur_dist = cur_dist + 1;
                split = tail as int;
            }
        }
        let pair = queue[head] as usize;
        head += 1;
        let (sa_, sb_) = (pair / sb, pair % sb);
        let mut r: usize = 0;
        while r < n_reps
            invariant_except_break
                found == usize::MAX,
                forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 ==>
                    (!a.accept@[p / (sb as int)] || !b.accept@[p % (sb as int)])
                    && 0 <= qpos[p] < tail && queue@[qpos[p]] as int == p,
            invariant
                a.wf(),
                b.wf(),
                sb == b.accept@.len(),
                start == sb + 1,
                start < CAP,
                n_reps <= 256,
                rep_for.len() == 256,
                forall|b0: int| 0 <= b0 < 256 ==> {
                    let r0 = #[trigger] rep_for[b0];
                    0 <= r0 < n_reps
                        && a.classes@[reps@[r0] as int] == a.classes@[b0]
                        && b.classes@[reps@[r0] as int] == b.classes@[b0]
                },
                0 <= r <= n_reps,
                0 < head <= split <= tail <= CAP,
                cur_dist < head,
                pair == queue@[head - 1] as usize,
                pair < CAP,
                from@[pair as int] != 0,
                dist_of[pair as int] == cur_dist,
                sa_ == pair / sb,
                sb_ == pair % sb,
                0 < sa_ < a.accept@.len(),
                0 < sb_ < sb,
                from@[start as int] == start + 1,
                word_of.len() == CAP,
                dist_of.len() == CAP,
                qpos.len() == CAP,
                word_of[start as int] == Seq::<u8>::empty(),
                dist_of[start as int] == 0,
                parent_ok(from@, by@, word_of, dist_of, start as int),
                forall|i: int| 0 <= i < tail ==> (#[trigger] queue@[i] as int) < CAP && from@[queue@[i] as int] != 0,
                forall|i: int| head <= i < split ==> dist_of[#[trigger] queue@[i] as int] == cur_dist,
                forall|i: int| split <= i < tail ==> dist_of[#[trigger] queue@[i] as int] == cur_dist + 1,
                forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 ==> {
                    let s_a = p / (sb as int);
                    let s_b = p % (sb as int);
                    0 < s_a < a.accept@.len()
                        && 0 < s_b < sb
                        && a.run_from(1, word_of[p]) == s_a
                        && b.run_from(1, word_of[p]) == s_b
                        && word_of[p].len() == dist_of[p]
                        && dist_of[p] <= cur_dist + 1
                        && dist_of[p] < CAP
                },
                forall|p: int| 0 <= p < CAP && #[trigger] from@[p] != 0 && p != found as int ==>
                    (!a.accept@[p / (sb as int)] || !b.accept@[p % (sb as int)])
                    && 0 <= qpos[p] < tail && queue@[qpos[p]] as int == p,
                forall|i: int, byte: u8| #![trigger queue@[i], a.step_spec(queue@[i] as int / (sb as int), byte)] 0 <= i < head - 1 ==> {
                    let p = queue@[i] as int;
                    let s_a = p / (sb as int);
                    let s_b = p % (sb as int);
                    let ta = a.step_spec(s_a, byte);
                    let tb = b.step_spec(s_b, byte);
                    (ta != 0 && tb != 0) ==> (
                        ta * sb + tb < CAP
                            && from@[ta * sb + tb] != 0
                            && dist_of[ta * sb + tb] <= dist_of[p] + 1
                    )
                },
                forall|r0: int| 0 <= r0 < r ==> {
                    let byte = #[trigger] reps@[r0];
                    let ta = a.step_spec(sa_ as int, byte);
                    let tb = b.step_spec(sb_ as int, byte);
                    (ta != 0 && tb != 0) ==> (
                        ta * sb + tb < CAP
                            && from@[ta * sb + tb] != 0
                            && dist_of[ta * sb + tb] <= dist_of[pair as int] + 1
                    )
                },
                found != usize::MAX ==> (
                    found < CAP
                        && from@[found as int] != 0
                        && a.accept@[found as int / (sb as int)]
                        && b.accept@[found as int % (sb as int)]
                        && dist_of[found as int] == found_dist
                        && found_dist == cur_dist + 1
                ),
            ensures
                found == usize::MAX ==> r == n_reps,
            decreases n_reps - r,
        {
            let byte = reps[r];
            r += 1;
            let (ta, tb) = (a.step(sa_, byte), b.step(sb_, byte));
            if ta == 0 || tb == 0 {
                continue;
            }
            proof {
                assert((ta as int) * (sb as int) + (tb as int) <= u32::MAX as int) by (nonlinear_arith)
                    requires
                        ta < u16::MAX,
                        sb <= u16::MAX,
                        tb < sb;
            }
            let next = ta * sb + tb;
            if next >= CAP {
                return Verdict::TooLarge;
            }
            if from[next] != 0 {
                continue;
            }
            if dist_of_guard_too_large(tail) {
                return Verdict::TooLarge;
            }
            let ghost old_from = from@;
            let ghost old_by = by@;
            from[next] = pair as u32 + 1;
            by[next] = byte;
            proof {
                vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(next as int, sb as int, ta as int, tb as int);
                a.lemma_run_from_snoc(1, word_of[pair as int], byte);
                b.lemma_run_from_snoc(1, word_of[pair as int], byte);
                lemma_parent_ok_update(old_from, old_by, word_of, dist_of, start as int, pair as int, next as int, byte);
                word_of = word_of.update(next as int, word_of[pair as int].push(byte));
                dist_of = dist_of.update(next as int, dist_of[pair as int] + 1);
            }
            if a.accept[ta] && b.accept[tb] {
                found = next;
                proof {
                    found_dist = dist_of[next as int];
                }
                break;
            }
            queue[tail] = next as u32;
            proof {
                qpos = qpos.update(next as int, tail as int);
            }
            tail += 1;
        }
        proof {
            if found == usize::MAX {
                assert forall|byte: u8| {
                    let ta = #[trigger] a.step_spec(sa_ as int, byte);
                    let tb = b.step_spec(sb_ as int, byte);
                    (ta != 0 && tb != 0) ==> (
                        ta * sb + tb < CAP
                            && from@[ta * sb + tb] != 0
                            && dist_of[ta * sb + tb] <= dist_of[pair as int] + 1
                    )
                } by {
                    let r0 = rep_for[byte as int];
                    assert(0 <= r0 < r);
                    let rep_b = reps@[r0];
                    assert(reps@[r0] == rep_b);
                    assert(a.step_spec(sa_ as int, byte) == a.step_spec(sa_ as int, rep_b));
                    assert(b.step_spec(sb_ as int, byte) == b.step_spec(sb_ as int, rep_b));
                };
            }
        }
    }
    if found == usize::MAX {
        proof {
            assert forall|p: int, byte: u8| #![trigger from@[p], a.step_spec(p / (sb as int), byte)]
                0 <= p < CAP && from@[p] != 0
            implies {
                let s_a = p / (sb as int);
                let s_b = p % (sb as int);
                0 < s_a && s_a < a.accept@.len() && 0 < s_b && s_b < sb && {
                    let ta = a.step_spec(s_a, byte);
                    let tb = b.step_spec(s_b, byte);
                    (ta != 0 && tb != 0) ==> (
                        ta * sb + tb < CAP
                            && from@[ta * sb + tb] != 0
                            && dist_of[ta * sb + tb] <= dist_of[p] + 1
                    )
                }
            } by {
                let qi = qpos[p];
                assert(0 <= qi < head && queue@[qi] as int == p);
            };
            assert forall|w: Seq<u8>| !(a.accepts(w) && b.accepts(w)) by {
                lemma_no_shorter_accept(a, b, sb as int, &from, dist_of, (w.len() + 1) as nat, w);
            };
        }
        return Verdict::Disjoint;
    }
    let wit = reconstruct_witness(&from, &by, start, found, Ghost(word_of), Ghost(dist_of));
    proof {
        let w = word_of[found as int];
        assert(a.accepts(w) && b.accepts(w));
        assert(w.len() == wit.len);
        if found_dist > 0 {
            assert forall|p: int, byte: u8| #![trigger from@[p], a.step_spec(p / (sb as int), byte)]
                0 <= p < CAP && from@[p] != 0 && dist_of[p] < cur_dist
            implies {
                let s_a = p / (sb as int);
                let s_b = p % (sb as int);
                0 < s_a && s_a < a.accept@.len() && 0 < s_b && s_b < sb && {
                    let ta = a.step_spec(s_a, byte);
                    let tb = b.step_spec(s_b, byte);
                    (ta != 0 && tb != 0) ==> (
                        ta * sb + tb < CAP
                            && from@[ta * sb + tb] != 0
                            && dist_of[ta * sb + tb] <= dist_of[p] + 1
                    )
                }
            } by {
                assert(p != found as int);
                let qi = qpos[p];
                assert(0 <= qi < tail && queue@[qi] as int == p);
                assert(qi < head - 1);
            };
        }
        assert forall|w2: Seq<u8>| (a.accepts(w2) && b.accepts(w2)) implies w.len() <= w2.len() by {
            if w2.len() < w.len() {
                if found_dist > 0 {
                    if w2.len() < cur_dist {
                        lemma_no_shorter_accept(a, b, sb as int, &from, dist_of, cur_dist, w2);
                    } else {
                        assert(w2.len() == cur_dist);
                        lemma_prefix_reached(a, b, sb as int, &from, dist_of, cur_dist, w2, w2.len() as int);
                        assert(w2.subrange(0, w2.len() as int) =~= w2);
                        let ca = a.run_from(1, w2);
                        let cb = b.run_from(1, w2);
                        let p = ca * sb + cb;
                        vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(p, sb as int, ca, cb);
                        assert(p != found as int);
                        assert(!a.accept@[ca] || !b.accept@[cb]);
                    }
                }
            }
        };
    }
    Verdict::Shared(wit)
}

#[inline(always)]
const fn dist_of_guard_too_large(tail: usize) -> (too_large: bool)
    ensures
        too_large == (tail >= CAP),
    no_unwind
{
    tail >= CAP
}

} // verus!

/// A message built without a heap: what a const panic says.
pub struct Message {
    bytes: [u8; 320],
    len: usize,
}

impl Message {
    pub const fn new() -> Message {
        Message { bytes: [0; 320], len: 0 }
    }

    pub const fn text(mut self, text: &str) -> Message {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() && self.len < self.bytes.len() {
            self.bytes[self.len] = bytes[i];
            self.len += 1;
            i += 1;
        }
        if i < bytes.len() {
            while self.len > 0 && (self.bytes[self.len - 1] & 0xC0) == 0x80 {
                self.len -= 1;
            }
            if self.len > 0 && (self.bytes[self.len - 1] & 0x80) != 0 {
                self.len -= 1;
            }
        }
        self
    }

    const fn byte(mut self, byte: u8) -> Message {
        if self.len < self.bytes.len() {
            self.bytes[self.len] = byte;
            self.len += 1;
        }
        self
    }

    /// A witness in quotes, a byte that is not printable ASCII as `\xNN`.
    pub const fn witness(mut self, w: &Witness) -> Message {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self = self.byte(b'"');
        let shown = if w.len < SHOWN { w.len } else { SHOWN };
        let mut i = 0;
        while i < shown {
            let byte = w.bytes[i];
            if byte == b'"' || byte == b'\\' {
                self = self.byte(b'\\').byte(byte);
            } else if byte >= 0x20 && byte < 0x7f {
                self = self.byte(byte);
            } else {
                self = self.text("\\x").byte(HEX[(byte >> 4) as usize]).byte(HEX[(byte & 15) as usize]);
            }
            i += 1;
        }
        self = self.byte(b'"');
        if w.len > SHOWN {
            self = self.text("…");
        }
        self
    }

    pub const fn as_str(&self) -> &str {
        match core::str::from_utf8(self.bytes.split_at(self.len).0) {
            Ok(text) => text,
            Err(_) => "two leaves read one text",
        }
    }
}

/// The walk of [`shared`] as a value, for an assertion the derive
/// spells itself (so that the panic is its own tokens, at the
/// attribute): `None` where the two leaves are told apart, a message
/// saying the text both read where they are not, and one saying the
/// languages are too large to compare where the walk was not decided.
pub const fn refusal(a_name: &str, a: &Lang, b_name: &str, b: &Lang) -> Option<Message> {
    match shared(a, b) {
        Verdict::Disjoint => None,
        Verdict::Shared(w) => {
            let may = if a.exact && b.exact { "` both read " } else { "` may both read " };
            let m = Message::new().text("`").text(a_name).text("` and `").text(b_name).text(may).witness(&w);
            Some(m.text(": an untagged enum's variants are told apart by what they read"))
        }
        Verdict::TooLarge => Some(Message::new().text("`").text(a_name).text("` and `").text(b_name).text("` are too large to compare: say `#[parso(allow_undecided)]` on the enum")),
    }
}

/// What the second stage of the untagged order check makes of one pair
/// of an untagged enum's variants: [`Told::Apart`] where some leaf
/// tells them apart — the kinds of value the later writes there none
/// the earlier reads, or, text being all they share there, the
/// languages of what they read disjoint — [`Told::ByText`] where text
/// is all they share and the languages are not, the refusal in tow,
/// and [`Told::ByKinds`] where a leaf shares a kind besides text or
/// there is no leaf at all, which the first stage's refusal by kinds
/// owns. What a derive's named `TOLD_APART` const holds, the checks in
/// its `read` matching on it.
// A `Message` is large beside the two empty variants, and none of this
// is built at run time: it is a const's own value.
#[allow(clippy::large_enum_variant)]
pub enum Told {
    /// Some leaf tells the pair apart: the enum's order is sound.
    Apart,
    /// Text is all the pair shares and the languages are not disjoint:
    /// the refusal, saying the text both read.
    ByText(Message),
    /// A leaf shares a kind besides text, or there is no leaf: the
    /// kinds stage's own refusal owns the pair.
    ByKinds,
}

/// One pair of an untagged enum's variants, told apart by what they
/// read: [`Told`] of the pair's leaves, each the kinds of value the
/// later variant writes there, the kinds the earlier one reads there,
/// and the language of text each reads there. `j` and `k` name the
/// variants, for the refusal. A leaf tells the pair apart where the
/// kinds of what the later writes there are none the earlier reads, or
/// where text is all they share there and the languages are disjoint;
/// where text is all every leaf shares and no leaf's languages are
/// disjoint, the first leaf's refusal is the pair's — the other leaves
/// share a text too, none of them told apart either.
pub const fn told_apart(j: &str, k: &str, leaves: &[(u16, u16, &Lang, &Lang)]) -> Told {
    let mut i = 0;
    while i < leaves.len() {
        let (written, kinds, jt, kt) = leaves[i];
        let both = written & kinds;
        if both == 0 {
            return Told::Apart;
        }
        if both == crate::kind::TEXT && let Verdict::Disjoint = shared(jt, kt) {
            return Told::Apart;
        }
        i += 1;
    }
    // No leaf tells the pair apart. A leaf that shares a kind besides
    // text, or no leaf at all — a `flatten` field, which nothing tells
    // apart — is the kinds stage's to refuse.
    let mut i = 0;
    while i < leaves.len() {
        if leaves[i].0 & leaves[i].1 != crate::kind::TEXT {
            return Told::ByKinds;
        }
        i += 1;
    }
    match leaves.len() {
        0 => Told::ByKinds,
        _ => match refusal(j, leaves[0].2, k, leaves[0].3) {
            Some(m) => Told::ByText(m),
            None => Told::Apart,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The languages the check is walked against, as `lang;` in a
    // `lexer!`/`parser!` will emit them: byte classes, transitions and
    // accepting states, `exact`.
    /// A stamp, `0000-00-00T00:00:00Z` and no more.
    /// 22 states (one dead), 6 byte classes.
    const STAMP: Lang = Lang { classes: &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], trans: &[0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 12, 0, 0, 0, 13, 0, 0, 0, 0, 0, 14, 0, 0, 0, 0, 0, 0, 15, 0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 17, 0, 0, 0, 0, 0, 0, 18, 0, 0, 0, 0, 19, 0, 0, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 21, 0, 0, 0, 0, 0, 0], width: 6, accept: &[false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, true], exact: true };
    /// A date with a time after it or none: holds the stamp, and `0000-00-00` too.
    /// 22 states (one dead), 6 byte classes.
    const DATE_TIME: Lang = Lang { classes: &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], trans: &[0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 11, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 13, 0, 0, 0, 0, 0, 14, 0, 0, 0, 0, 0, 0, 15, 0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 17, 0, 0, 0, 0, 0, 0, 18, 0, 0, 0, 0, 19, 0, 0, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 21, 0, 0, 0, 0, 0, 0], width: 6, accept: &[false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, false, false, false, true, true], exact: true };
    /// Four numbers dot to dot.
    /// 9 states (one dead), 3 byte classes.
    const IPV4: Lang = Lang { classes: &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], trans: &[0, 0, 0, 0, 0, 2, 0, 3, 2, 0, 0, 4, 0, 5, 4, 0, 0, 6, 0, 7, 6, 0, 0, 8, 0, 0, 8], width: 3, accept: &[false, false, false, false, false, false, false, false, true], exact: true };
    /// A `é` and bytes past ASCII, ending in a byte no text holds: a witness to escape.
    /// 5 states (one dead), 5 byte classes.
    const ODD: Lang = Lang { classes: &[0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 4, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1], trans: &[0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 4, 0, 3, 3, 0, 0, 0, 0, 0, 0], width: 5, accept: &[false, false, false, false, true], exact: true };

    /// 200 states of counting, 202 with the dead and the end state:
    /// two languages of them have more pairs of states than `CAP`
    /// holds, so the walk is not decided.
    const STATES: usize = 202;

    /// A language counting `letter` mod 200, `other` leaving it be,
    /// ending in `end`.
    const fn counter(letter: u8, other: u8, end: u8) -> ([u8; 256], [u16; STATES * 4], [bool; STATES]) {
        let mut classes = [0u8; 256];
        classes[letter as usize] = 1;
        classes[other as usize] = 2;
        classes[end as usize] = 3;
        let mut trans = [0u16; STATES * 4];
        let mut i = 0;
        while i < STATES - 2 {
            trans[(1 + i) * 4 + 1] = (1 + (i + 1) % (STATES - 2)) as u16;
            trans[(1 + i) * 4 + 2] = (1 + i) as u16;
            i += 1;
        }
        trans[4 + 3] = (STATES - 1) as u16;
        let mut accept = [false; STATES];
        accept[STATES - 1] = true;
        (classes, trans, accept)
    }

    const CA200: Lang = {
        const TABLES: ([u8; 256], [u16; STATES * 4], [bool; STATES]) = counter(b'a', b'b', b'x');
        Lang { classes: &TABLES.0, trans: &TABLES.1, width: 4, accept: &TABLES.2, exact: true }
    };
    const CB200: Lang = {
        const TABLES: ([u8; 256], [u16; STATES * 4], [bool; STATES]) = counter(b'b', b'a', b'y');
        Lang { classes: &TABLES.0, trans: &TABLES.1, width: 4, accept: &TABLES.2, exact: true }
    };

    #[test]
    fn a_stamp_and_a_date_time_share_the_shortest_stamp() {
        match shared(&STAMP, &DATE_TIME) {
            Verdict::Shared(w) => {
                assert_eq!(w.len, 20);
                assert_eq!(&w.bytes[..20], b"0000-00-00T00:00:00Z");
            }
            _ => panic!("not shared"),
        }
    }

    #[test]
    fn a_stamp_and_an_ipv4_are_disjoint() {
        assert!(matches!(shared(&STAMP, &IPV4), Verdict::Disjoint));
    }

    #[test]
    fn two_200_state_languages_are_too_large_to_compare() {
        assert!(matches!(shared(&CA200, &CB200), Verdict::TooLarge));
        let m = refusal("A", &CA200, "B", &CB200).unwrap();
        assert_eq!(m.as_str(), "`A` and `B` are too large to compare: say `#[parso(allow_undecided)]` on the enum");
    }

    #[test]
    fn a_witness_past_ascii_is_escaped() {
        match shared(&Lang::ANY, &ODD) {
            Verdict::Shared(w) => {
                assert_eq!(w.len, 3);
                assert_eq!(&w.bytes[..3], &[0xc3, 0xa9, 0x00]);
                assert_eq!(Message::new().witness(&w).as_str(), "\"\\xc3\\xa9\\x00\"");
            }
            _ => panic!("not shared"),
        }
    }

    #[test]
    fn any_holds_every_text() {
        assert!(Lang::ANY.has("anything"));
        assert!(Lang::ANY.has(""));
        assert!(!STAMP.has("anything"));
        assert!(STAMP.has("0000-00-00T00:00:00Z"));
    }

    #[test]
    fn refusal_names_the_leaves_and_the_text_both_read() {
        let m = refusal("At", &STAMP, "Loose", &DATE_TIME).unwrap();
        assert_eq!(m.as_str(), "`At` and `Loose` both read \"0000-00-00T00:00:00Z\": an untagged enum's variants are told apart by what they read");
    }

    #[test]
    fn refusal_of_a_superset_says_may() {
        let m = refusal("At", &STAMP, "Any", &Lang::ANY).unwrap();
        assert_eq!(m.as_str(), "`At` and `Any` may both read \"0000-00-00T00:00:00Z\": an untagged enum's variants are told apart by what they read");
    }

    // The walk runs in const evaluation: what a derive's `const _` item
    // holds, the refusal said there.
    const _: () = match refusal("At", &STAMP, "From", &IPV4) {
        Some(m) => panic!("{}", m.as_str()),
        None => (),
    };

    /// One leaf of a pair, text being all it shares: the later writes
    /// the text kind, the earlier reads it, each its own language.
    const fn text_leaf<'a>(jt: &'a Lang, kt: &'a Lang) -> (u16, u16, &'a Lang, &'a Lang) {
        (crate::kind::TEXT, crate::kind::TEXT, jt, kt)
    }

    #[test]
    fn a_pair_of_leaves_told_apart_by_kinds_or_by_language() {
        // Kinds tell a pair apart: an integer written against a text
        // read, whatever the languages.
        let told = told_apart("A", "B", &[(crate::kind::INT, crate::kind::TEXT, &Lang::ANY, &Lang::ANY)]);
        assert!(matches!(told, Told::Apart));
        // Text is all they share and the languages are disjoint: told
        // apart by what they read.
        let told = told_apart("At", "V4", &[text_leaf(&STAMP, &IPV4)]);
        assert!(matches!(told, Told::Apart));
        // A leaf sharing a kind besides text is the kinds stage's.
        let told = told_apart("A", "B", &[(crate::kind::MAP, crate::kind::MAP, &Lang::ANY, &Lang::ANY)]);
        assert!(matches!(told, Told::ByKinds));
        // No leaf at all — a `flatten` field — likewise.
        assert!(matches!(told_apart("A", "B", &[]), Told::ByKinds));
        // One leaf told apart by kinds saves a pair another leaf of
        // which shares a kind besides text.
        let told = told_apart("A", "B", &[(crate::kind::MAP, crate::kind::MAP, &Lang::ANY, &Lang::ANY), (crate::kind::INT, crate::kind::TEXT, &Lang::ANY, &Lang::ANY)]);
        assert!(matches!(told, Told::Apart));
        // One leaf told apart by its language saves it too.
        let told = told_apart("A", "B", &[(crate::kind::TEXT, crate::kind::TEXT, &STAMP, &DATE_TIME), (crate::kind::TEXT, crate::kind::TEXT, &STAMP, &IPV4)]);
        assert!(matches!(told, Told::Apart));
    }

    #[test]
    fn a_pair_the_languages_do_not_tell_apart_is_refused_saying_the_text() {
        // The `Both` case: two exact languages sharing the stamp.
        let Told::ByText(m) = told_apart("At", "Loose", &[text_leaf(&STAMP, &DATE_TIME)]) else { panic!("not refused") };
        assert_eq!(m.as_str(), "`At` and `Loose` both read \"0000-00-00T00:00:00Z\": an untagged enum's variants are told apart by what they read");
        // The `MayBoth` case: a superset, `may both read`.
        let Told::ByText(m) = told_apart("At", "Any", &[text_leaf(&STAMP, &Lang::ANY)]) else { panic!("not refused") };
        assert_eq!(m.as_str(), "`At` and `Any` may both read \"0000-00-00T00:00:00Z\": an untagged enum's variants are told apart by what they read");
        // The `TooLarge` case: the walk not decided.
        let Told::ByText(m) = told_apart("A", "B", &[text_leaf(&CA200, &CB200)]) else { panic!("not refused") };
        assert_eq!(m.as_str(), "`A` and `B` are too large to compare: say `#[parso(allow_undecided)]` on the enum");
        // The first leaf's refusal where every leaf shares a text: the
        // second would say its own.
        let Told::ByText(m) = told_apart("At", "Loose", &[text_leaf(&Lang::ANY, &Lang::ANY), text_leaf(&STAMP, &DATE_TIME)]) else { panic!("not refused") };
        assert!(m.as_str().starts_with("`At` and `Loose` may both read \"\""), "{}", m.as_str());
    }
}
