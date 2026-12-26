//! A probe, rung J1 of the IR plan: what a lexer built while a program
//! runs reads at when each state of its merged automaton says how it is
//! passed, and nothing else is known of the tokens. The automaton is
//! read from the lexer's IR, the tables every back end runs, so what
//! the probe measures is what the emitted scanners are printed from.
//! The states are numbered so that one compare tells a plain state from
//! the rest: dead, then plain, then the ones with a way past them, then
//! the final ones, which accept and lead nowhere, so a token ends there
//! with no byte read after it.
//!
//! The ways, each a fact of the state's own row:
//! - needles: every byte but at most three stays, a string's body, passed
//!   a word at a time (the IR's `Way::Needles`);
//! - a loop: some bytes stay, a number's digits or a name's body, passed
//!   by a table of the row with no load that waits on the state;
//! - a path: one set of bytes leads on, and so for the states after, a
//!   literal's letters or an escape's hex digits, passed by the sets.
//!
//! `Opts` turns each on, so the bin says what each is worth.

use parso_core::ir::Automaton;
use parso_core::modes::{ModeStack, Transition};

#[derive(Clone, Copy, Debug, Default)]
pub struct Opts {
    /// A state no token is reached from is dead.
    pub trim: bool,
    pub needles: bool,
    pub loops: bool,
    pub paths: bool,
    pub finals: bool,
    /// A needle state's high bytes stay where every character of UTF-8
    /// read from it comes back to it: the input is a `str`.
    pub utf8: bool,
    /// Needles are found by `parso_core::scan::find_any_of`.
    pub kernel: bool,
    /// The byte a needle state is entered at is looked at before the
    /// kernel is called: an escape after an escape.
    pub lead: bool,
    /// A loop whose bytes are one range is a compare, no table.
    pub range: bool,
}

impl Opts {
    pub const ALL: Opts = Opts { trim: true, needles: true, loops: true, paths: true, finals: true, utf8: true, kernel: true, lead: true, range: true };
}

type Set = Box<[bool; 256]>;

enum How {
    Needles { needles: [u8; 3], n: u8, high_exits: bool },
    /// Needles of a state whose high bytes stay, by the kernel.
    Find { needles: [u8; 3], n: u8, lead: bool },
    /// A loop over the bytes `lo..=lo + span`.
    Range { lo: u8, span: u8 },
    Loop(Set),
    Path { sets: Vec<Set>, to: u16 },
}

pub struct Accel {
    /// `[state * 256 + byte]`; state 0 is dead.
    trans: Vec<u16>,
    /// 0, or the kind and one.
    accept: Vec<u16>,
    start: u16,
    /// States `1..=plain` are walked a byte a step.
    plain: usize,
    first_accel: usize,
    first_final: usize,
    how: Vec<How>,
    ws: Set,
    /// How many states are of each sort: plain, needles, loops, paths, final.
    pub census: [usize; 5],
}

const LO: u64 = 0x0101_0101_0101_0101;
const HI: u64 = 0x8080_8080_8080_8080;

fn has_zero_byte(v: u64) -> bool {
    v.wrapping_sub(LO) & !v & HI != 0
}

/// Whether every character of UTF-8 past ASCII, read from `s`, leads back
/// to `s` through states no token ends in.
fn utf8_closed(trans: &[u32], accepting: &[Option<usize>], s: usize) -> bool {
    // What may follow: (first byte's range, how many of 80..BF after it).
    const AFTER: [(u8, u8, u8, u8, u8); 9] = [
        (0xC2, 0xDF, 0x80, 0xBF, 0),
        (0xE0, 0xE0, 0xA0, 0xBF, 1),
        (0xE1, 0xEC, 0x80, 0xBF, 1),
        (0xED, 0xED, 0x80, 0x9F, 1),
        (0xEE, 0xEF, 0x80, 0xBF, 1),
        (0xF0, 0xF0, 0x90, 0xBF, 2),
        (0xF1, 0xF3, 0x80, 0xBF, 2),
        (0xF4, 0xF4, 0x80, 0x8F, 2),
        (0, 0, 0, 0, 0),
    ];
    let step = |from: &[usize], lo: u8, hi: u8| -> Option<Vec<usize>> {
        let mut to: Vec<usize> = Vec::new();
        for q in from {
            for b in lo..=hi {
                let next = trans[q * 256 + b as usize] as usize;
                if next == 0 {
                    return None;
                }
                if !to.contains(&next) {
                    to.push(next);
                }
            }
        }
        Some(to)
    };
    let inner = |states: &[usize]| states.iter().all(|q| accepting[*q].is_none());
    AFTER[..8].iter().all(|&(lead_lo, lead_hi, lo, hi, more)| {
        let Some(mut at) = step(&[s], lead_lo, lead_hi) else { return false };
        let Some(next) = (inner(&at)).then(|| step(&at, lo, hi)).flatten() else { return false };
        at = next;
        for _ in 0..more {
            let Some(next) = (inner(&at)).then(|| step(&at, 0x80, 0xBF)).flatten() else { return false };
            at = next;
        }
        at == [s]
    })
}

impl Accel {
    pub fn new(a: &Automaton, ws: &[u8], opts: Opts) -> Accel {
        let n = a.states();
        // The IR's tables as the probe's own `u32` rows: the automaton is
        // trimmed already, so the probe's trim is a no-op on them.
        let mut trans: Vec<u32> = Vec::with_capacity(n * 256);
        for s in 0..n {
            trans.extend(a.row(s).iter().map(|&to| to as u32));
        }
        let accepting: Vec<Option<usize>> = (0..n).map(|s| a.accepts(s)).collect();
        let start = a.start() as u32;
        if opts.trim {
            // What reaches an accepting state, by the edges backwards.
            let mut reaches: Vec<bool> = accepting.iter().map(Option::is_some).collect();
            loop {
                let mut grew = false;
                for s in 1..n {
                    if !reaches[s] && trans[s * 256..s * 256 + 256].iter().any(|to| reaches[*to as usize]) {
                        reaches[s] = true;
                        grew = true;
                    }
                }
                if !grew {
                    break;
                }
            }
            for to in &mut trans {
                if !reaches[*to as usize] {
                    *to = 0;
                }
            }
        }
        let row = |s: usize| &trans[s * 256..s * 256 + 256];
        let set_of = |s: usize, to: u32| -> Set {
            let mut set = Box::new([false; 256]);
            for (b, next) in row(s).iter().enumerate() {
                set[b] = *next == to;
            }
            set
        };
        // The one state a state's live bytes all lead to, if it is so
        // and the state is none a token ends in.
        let only = |s: usize| -> Option<u32> {
            if accepting[s].is_some() || s == start as usize {
                return None;
            }
            let mut live = row(s).iter().filter(|to| **to != 0);
            let first = *live.next()?;
            (first as usize != s && live.all(|to| *to == first)).then_some(first)
        };
        // 0 plain, 1 needles, 2 loop, 3 path, 4 final.
        let mut sort = vec![0u8; n];
        let mut hows: Vec<Option<How>> = (0..n).map(|_| None).collect();
        for s in 1..n {
            let r = row(s);
            if opts.finals && accepting[s].is_some() && r.iter().all(|to| *to == 0) {
                sort[s] = 4;
                continue;
            }
            let stays = |b: usize| r[b] as usize == s;
            let low_exits: Vec<u8> = (0..0x80).filter(|b| !stays(*b)).map(|b| b as u8).collect();
            let (high_stay, high_exit) = ((0x80..256).any(stays), (0x80..256).any(|b| !stays(b)));
            let closed = opts.utf8 && low_exits.len() <= 3 && utf8_closed(&trans, &accepting, s);
            if opts.needles && low_exits.len() <= 3 && (closed || !(high_stay && high_exit)) {
                let mut needles = [0u8; 3];
                needles[..low_exits.len()].copy_from_slice(&low_exits);
                let n = low_exits.len() as u8;
                sort[s] = 1;
                hows[s] = Some(match opts.kernel && n > 0 && (closed || !high_exit) {
                    true => How::Find { needles, n, lead: opts.lead },
                    false => How::Needles { needles, n, high_exits: high_exit && !closed },
                });
                continue;
            }
            if opts.loops && (0..256).any(stays) {
                sort[s] = 2;
                let stay: Vec<usize> = (0..256).filter(|b| stays(*b)).collect();
                let (lo, hi) = (stay[0], stay[stay.len() - 1]);
                hows[s] = Some(match opts.range && hi - lo + 1 == stay.len() {
                    true => How::Range { lo: lo as u8, span: (hi - lo) as u8 },
                    false => How::Loop(set_of(s, s as u32)),
                });
                continue;
            }
            if opts.paths && let Some(mut to) = only(s) {
                let mut sets = vec![set_of(s, to)];
                while sets.len() < 16 && to as usize != s && let Some(next) = only(to as usize) {
                    sets.push(set_of(to as usize, next));
                    to = next;
                }
                if sets.len() >= 2 {
                    sort[s] = 3;
                    // `to` is renumbered below.
                    hows[s] = Some(How::Path { sets, to: to as u16 });
                }
            }
        }
        // Plain, then the ones with a way past, then final.
        let mut order: Vec<usize> = (1..n).collect();
        order.sort_by_key(|s| match sort[*s] {
            0 => 0,
            4 => 2,
            _ => 1,
        });
        let mut new = vec![0u16; n];
        for (at, s) in order.iter().enumerate() {
            new[*s] = at as u16 + 1;
        }
        let count = |f: &dyn Fn(u8) -> bool| sort[1..].iter().filter(|k| f(**k)).count();
        let plain = count(&|k| k == 0);
        let first_accel = plain + 1;
        let first_final = first_accel + count(&|k| (1..4).contains(&k));
        let mut out_trans = vec![0u16; n * 256];
        let mut accept = vec![0u16; n];
        let mut how = Vec::new();
        for s in std::iter::once(0).chain(order.iter().copied()) {
            let at = new[s] as usize;
            for b in 0..256 {
                out_trans[at * 256 + b] = new[trans[s * 256 + b] as usize];
            }
            accept[at] = accepting[s].map_or(0, |kind| kind as u16 + 1);
            match hows[s].take() {
                Some(How::Path { sets, to }) => how.push(How::Path { sets, to: new[to as usize] }),
                Some(other) => how.push(other),
                None => {}
            }
        }
        let mut ws_set = Box::new([false; 256]);
        for b in ws {
            ws_set[*b as usize] = true;
        }
        let census = [plain, count(&|k| k == 1), count(&|k| k == 2), count(&|k| k == 3), count(&|k| k == 4)];
        Accel { trans: out_trans, accept, start: new[start as usize], plain, first_accel, first_final, how, ws: ws_set, census }
    }

    /// The longest token at `from`: its kind and its length.
    #[inline(always)]
    pub fn token(&self, bytes: &[u8], from: usize) -> Option<(usize, usize)> {
        let len = bytes.len();
        let mut state = self.start as usize;
        let mut best: Option<(usize, usize)> = None;
        let mut i = from;
        while i < len {
            state = self.trans[state * 256 + bytes[i] as usize] as usize;
            i += 1;
            loop {
                if state.wrapping_sub(1) < self.plain {
                    let kind = self.accept[state];
                    if kind != 0 {
                        best = Some((kind as usize - 1, i - from));
                    }
                    break;
                }
                if state == 0 {
                    return best;
                }
                if state >= self.first_final {
                    return Some((self.accept[state] as usize - 1, i - from));
                }
                match &self.how[state - self.first_accel] {
                    How::Needles { needles, n, high_exits } => {
                        let (n, high_exits) = (*n as usize, *high_exits);
                        'chunks: while i + 8 <= len {
                            let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                            let mut exit = high_exits && (v & HI) != 0;
                            let mut k = 0;
                            while !exit && k < n {
                                exit |= has_zero_byte(v ^ (needles[k] as u64 * LO));
                                k += 1;
                            }
                            if exit {
                                break 'chunks;
                            }
                            i += 8;
                        }
                        while i < len {
                            let b = bytes[i];
                            let mut exit = high_exits && b >= 0x80;
                            let mut k = 0;
                            while !exit && k < n {
                                exit |= b == needles[k];
                                k += 1;
                            }
                            if exit {
                                break;
                            }
                            i += 1;
                        }
                    }
                    How::Find { needles, n, lead } => {
                        let needles = &needles[..*n as usize];
                        if !(*lead && i < len && needles.contains(&bytes[i])) {
                            i = parso_core::scan::find_any_of::<2>(bytes, i, needles);
                        }
                    }
                    How::Range { lo, span } => {
                        while i < len && bytes[i].wrapping_sub(*lo) <= *span {
                            i += 1;
                        }
                    }
                    How::Loop(stay) => {
                        while i < len && stay[bytes[i] as usize] {
                            i += 1;
                        }
                    }
                    How::Path { sets, to } => {
                        for set in sets {
                            match bytes.get(i) {
                                Some(b) if set[*b as usize] => i += 1,
                                _ => return best,
                            }
                        }
                        state = *to as usize;
                        continue;
                    }
                }
                let kind = self.accept[state];
                if kind != 0 {
                    best = Some((kind as usize - 1, i - from));
                }
                break;
            }
        }
        best
    }

    #[inline(always)]
    fn skip_ws(&self, bytes: &[u8], mut pos: usize) -> usize {
        while pos < bytes.len() && self.ws[bytes[pos] as usize] {
            pos += 1;
        }
        pos
    }

    /// The tokens of `bytes` to `sink`, kind, start and end; or where no
    /// token starts.
    #[inline(always)]
    pub fn lex(&self, bytes: &[u8], mut sink: impl FnMut(usize, usize, usize)) -> Result<(), usize> {
        let mut pos = 0;
        loop {
            pos = self.skip_ws(bytes, pos);
            if pos == bytes.len() {
                return Ok(());
            }
            let (kind, len) = self.token(bytes, pos).ok_or(pos)?;
            sink(kind, pos, pos + len);
            pos += len;
        }
    }
}

/// A lexer with modes: an automaton a mode, each mode's flat kind map, and
/// what each local token does to the stack of modes.
pub struct Moded {
    pub modes: Vec<(Accel, Vec<usize>, Vec<Transition>)>,
}

impl Moded {
    /// As [`Accel::lex`], and how many modes the input ends inside.
    #[inline(always)]
    pub fn lex(&self, bytes: &[u8], mut sink: impl FnMut(usize, usize, usize)) -> Result<usize, usize> {
        let mut stack = ModeStack::new();
        let mut pos = 0;
        loop {
            let (mode, kind_map, then) = &self.modes[stack.current()];
            pos = mode.skip_ws(bytes, pos);
            if pos == bytes.len() {
                return Ok(stack.depth());
            }
            let (local, len) = mode.token(bytes, pos).ok_or(pos)?;
            let kind = kind_map[local];
            stack.apply(then[local]).map_err(|_| pos)?;
            sink(kind, pos, pos + len);
            pos += len;
        }
    }
}
