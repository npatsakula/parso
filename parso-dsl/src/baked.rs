//! A grammar's LR(1) tables as text: what `parser!` writes out of the
//! tables it built, and what its `handle()` reads them back from, so a
//! handle of a compiled parser builds nothing and proves nothing again.
//! No API: the text is the macro's and this crate's, of one version.
//!
//! The text is numbers and strings, a space after each: a string is its
//! length in bytes, `:` and its bytes. An action is 0 for an error, 1 to
//! accept, `2 + 2s` to shift to `s` and `3 + 2r` to reduce by `r`; a goto
//! is 0 for none and `1 + s`; a run of n zeros of either is `zn`.

use parso_core::lr::{Action, ExpectedTerm, LrParts};

const MAGIC: &str = "lr1";

/// `parts` as text, names of any string type.
pub fn encode<Pn: AsRef<str>, Pr: AsRef<str>, Nd: AsRef<str>>(parts: &LrParts<char, Pn, Pr, Nd>) -> String {
    let mut out = String::new();
    let num = |out: &mut String, n: u64| {
        out.push_str(&n.to_string());
        out.push(' ');
    };
    let string = |out: &mut String, s: &str| {
        out.push_str(&s.len().to_string());
        out.push(':');
        out.push_str(s);
        out.push(' ');
    };
    // Numbers with the zeros in runs.
    let run = |out: &mut String, cells: &mut dyn Iterator<Item = u64>| {
        let mut zeros = 0u64;
        let flush = |out: &mut String, zeros: &mut u64| {
            match *zeros {
                0 => {}
                1 => out.push_str("0 "),
                n => {
                    out.push('z');
                    out.push_str(&n.to_string());
                    out.push(' ');
                }
            }
            *zeros = 0;
        };
        for cell in cells {
            if cell == 0 {
                zeros += 1;
            } else {
                flush(out, &mut zeros);
                out.push_str(&cell.to_string());
                out.push(' ');
            }
        }
        flush(out, &mut zeros);
    };
    string(&mut out, MAGIC);
    num(&mut out, parts.cols as u64);
    num(&mut out, u64::from(parts.initial));
    num(&mut out, parts.terms.len() as u64);
    for term in &parts.terms {
        match term {
            ExpectedTerm::Exact(c) => num(&mut out, 2 * u64::from(*c as u32)),
            ExpectedTerm::Payload(p) => {
                num(&mut out, 1);
                string(&mut out, p.as_ref());
            }
            ExpectedTerm::Eof => unreachable!("the end of input is no term of the parts"),
        }
    }
    num(&mut out, parts.nodes.len() as u64);
    for node in &parts.nodes {
        string(&mut out, node.as_ref());
    }
    num(&mut out, parts.rules.len() as u64);
    for (lhs, key, syms) in &parts.rules {
        num(&mut out, u64::from(*lhs));
        match key {
            None => num(&mut out, 0),
            Some(key) => {
                num(&mut out, 1);
                string(&mut out, key.as_ref());
            }
        }
        num(&mut out, syms.len() as u64);
        for &(nt, at) in syms {
            num(&mut out, 2 * u64::from(at) + u64::from(nt));
        }
    }
    num(&mut out, parts.actions.len() as u64);
    run(
        &mut out,
        &mut parts.actions.iter().map(|action| match *action {
            Action::Error => 0,
            Action::Accept => 1,
            Action::Shift(s) => 2 + 2 * u64::from(s),
            Action::Reduce(r) => 3 + 2 * u64::from(r),
        }),
    );
    num(&mut out, parts.gotos.len() as u64);
    run(&mut out, &mut parts.gotos.iter().map(|goto| goto.map_or(0, |s| 1 + u64::from(s))));
    out
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    /// Zeros of a run still to give.
    zeros: u64,
}

impl<'a> Reader<'a> {
    fn word(&mut self) -> &'a str {
        let rest = &self.text[self.at..];
        let end = rest.find(' ').expect("baked tables end each item with a space");
        self.at += end + 1;
        &rest[..end]
    }

    fn num(&mut self) -> u64 {
        self.word().parse().expect("baked tables: a number")
    }

    fn string(&mut self) -> &'a str {
        let rest = &self.text[self.at..];
        let colon = rest.find(':').expect("baked tables: a string's length");
        let len: usize = rest[..colon].parse().expect("baked tables: a string's length");
        let s = &rest[colon + 1..colon + 1 + len];
        self.at += colon + 1 + len + 1;
        s
    }

    /// A number of a run of numbers with the zeros in runs.
    fn cell(&mut self) -> u64 {
        if self.zeros > 0 {
            self.zeros -= 1;
            return 0;
        }
        let word = self.word();
        match word.strip_prefix('z') {
            Some(n) => {
                self.zeros = n.parse::<u64>().expect("baked tables: a run") - 1;
                0
            }
            None => word.parse().expect("baked tables: a number"),
        }
    }
}

/// The parts [`encode`] wrote. Panics on text it did not write.
pub fn decode(text: &str) -> LrParts<char, String, String, String> {
    let mut r = Reader { text, at: 0, zeros: 0 };
    assert_eq!(r.string(), MAGIC, "baked tables of another version");
    let cols = r.num() as usize;
    let initial = r.num() as u32;
    let terms = (0..r.num())
        .map(|_| match r.num() {
            1 => ExpectedTerm::Payload(r.string().to_string()),
            c => ExpectedTerm::Exact(char::from_u32((c / 2) as u32).expect("baked tables: a char")),
        })
        .collect();
    let nodes = (0..r.num()).map(|_| r.string().to_string()).collect();
    let rules = (0..r.num())
        .map(|_| {
            let lhs = r.num() as u32;
            let key = (r.num() == 1).then(|| r.string().to_string());
            let syms = (0..r.num()).map(|_| r.num()).map(|sym| (sym & 1 == 1, (sym / 2) as u32)).collect();
            (lhs, key, syms)
        })
        .collect();
    let actions = (0..r.num())
        .map(|_| match r.cell() {
            0 => Action::Error,
            1 => Action::Accept,
            n if n % 2 == 0 => Action::Shift((n / 2 - 1) as u32),
            n => Action::Reduce(((n - 3) / 2) as u32),
        })
        .collect();
    let gotos = (0..r.num()).map(|_| r.cell().checked_sub(1).map(|s| s as u32)).collect();
    assert_eq!(r.at, text.len(), "baked tables: text past the tables");
    LrParts { terms, rules, nodes, cols, actions, gotos, initial }
}
