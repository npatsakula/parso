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

const ONE_CLASS: [u8; 256] = [0; 256];

impl Lang {
    /// Every text: what a `FromStr` type, a `String`, is said to read.
    pub const ANY: Lang = Lang { classes: &ONE_CLASS, trans: &[0, 1], width: 1, accept: &[false, true], exact: false };

    pub const fn states(&self) -> usize {
        self.accept.len()
    }

    const fn step(&self, state: usize, byte: u8) -> usize {
        self.trans[state * self.width + self.classes[byte as usize] as usize] as usize
    }

    /// Whether the language holds `text`: an alias, a unit variant's name.
    pub const fn has(&self, text: &str) -> bool {
        let bytes = text.as_bytes();
        let (mut state, mut i) = (1, 0);
        while i < bytes.len() && state != 0 {
            state = self.step(state, bytes[i]);
            i += 1;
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

/// The shortest text both languages hold, by a breadth-first walk of the
/// pairs of states; [`CAP`] bounds the pairs reached. No heap: three
/// arrays of [`CAP`].
pub const fn shared(a: &Lang, b: &Lang) -> Verdict {
    // One byte of each pair of classes, a printable one where there is one.
    let mut reps = [0u8; 256];
    let mut n_reps = 0;
    let mut seen_class = [[false; 256]; 256];
    let mut pass = 0;
    while pass < 2 {
        let mut byte = 0usize;
        while byte < 256 {
            let printable = byte >= 0x20 && byte < 0x7f;
            if printable == (pass == 0) {
                let (ca, cb) = (a.classes[byte] as usize, b.classes[byte] as usize);
                if !seen_class[ca][cb] {
                    seen_class[ca][cb] = true;
                    reps[n_reps] = byte as u8;
                    n_reps += 1;
                }
            }
            byte += 1;
        }
        pass += 1;
    }
    let sb = b.states();
    // `from[pair]` is the pair it was reached from and one, 0 unreached.
    let mut from = [0u32; CAP];
    let mut by = [0u8; CAP];
    let mut queue = [0u32; CAP];
    let (mut head, mut tail) = (0, 0);
    let start = sb + 1;
    if start >= CAP {
        return Verdict::TooLarge;
    }
    from[start] = start as u32 + 1;
    queue[tail] = start as u32;
    tail += 1;
    let mut found = if a.accept[1] && b.accept[1] { start } else { usize::MAX };
    while head < tail && found == usize::MAX {
        let pair = queue[head] as usize;
        head += 1;
        let (sa_, sb_) = (pair / sb, pair % sb);
        let mut r = 0;
        while r < n_reps {
            let byte = reps[r];
            r += 1;
            let (ta, tb) = (a.step(sa_, byte), b.step(sb_, byte));
            if ta == 0 || tb == 0 {
                continue;
            }
            let next = ta * sb + tb;
            if next >= CAP {
                return Verdict::TooLarge;
            }
            if from[next] != 0 {
                continue;
            }
            from[next] = pair as u32 + 1;
            by[next] = byte;
            if a.accept[ta] && b.accept[tb] {
                found = next;
                break;
            }
            queue[tail] = next as u32;
            tail += 1;
        }
    }
    if found == usize::MAX {
        return Verdict::Disjoint;
    }
    // The text, last byte first, then turned.
    let mut len = 0;
    let mut at = found;
    while at != start {
        len += 1;
        at = from[at] as usize - 1;
    }
    let mut bytes = [0u8; SHOWN];
    let (mut at, mut i) = (found, len);
    while at != start {
        i -= 1;
        if i < SHOWN {
            bytes[i] = by[at];
        }
        at = from[at] as usize - 1;
    }
    Verdict::Shared(Witness { bytes, len })
}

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
        Verdict::TooLarge => Some(Message::new().text("the languages of `").text(a_name).text("` and `").text(b_name).text("` are too large to compare")),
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
        assert_eq!(m.as_str(), "the languages of `A` and `B` are too large to compare");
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
}
