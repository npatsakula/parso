//! Nix files read by `parso-nix` and by `rnix`: which each takes, and what
//! the reading costs. The documents are every `.nix` file under a
//! directory, nixpkgs being the one there is.
//!
//! First the verdicts: a file both take, a file both refuse, and the
//! files one of them refuses alone, each named with what was said of it.
//! Then, over the files both take, one after another: `scan`, our tokens;
//! `tree`, our tree; `tree ()`, the same with no spans; `rnix`, its tree.
//!
//! Figures are instructions a byte and cycles a byte, the least of the passes,
//! the cycles of the passes a performance core did all of, then MB/s by the
//! least time.
//!
//! With a fourth argument, damage: that many times each file both take
//! has a character taken out, put in or changed, and the two are asked
//! again; what one refuses alone is counted and shown.
//!
//! usage: `nix DIR [PASSES] [SHOWN] [DAMAGE]`
use parso_plan_lab::counters;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => files(&path, out),
            Ok(kind) if kind.is_file() && path.extension().is_some_and(|e| e == "nix") => out.push(path),
            _ => {}
        }
    }
}

fn row(stage: &str, size: usize, passes: usize, mut f: impl FnMut()) {
    let runs: Vec<([u64; 4], f64)> = (0..passes)
        .map(|_| {
            let (before, t0) = (counters::retired(), Instant::now());
            f();
            let (seconds, after) = (t0.elapsed().as_secs_f64(), counters::retired());
            (std::array::from_fn(|i| after[i] - before[i]), seconds)
        })
        .collect();
    let a_byte = |n: u64| n as f64 / size as f64;
    let instructions = a_byte(runs.iter().map(|(r, _)| r[0]).min().expect("a run"));
    let on_p = runs.iter().filter(|(r, _)| r[2] as f64 >= 0.999 * r[0] as f64).map(|(r, _)| r[1]).min();
    let cycles = match on_p {
        Some(cycles) => format!("{:8.2}  ", a_byte(cycles)),
        None => format!("{:8.2} E", a_byte(runs.iter().map(|(r, _)| r[1]).min().expect("a run"))),
    };
    let fastest = runs.iter().map(|(_, s)| *s).fold(f64::INFINITY, f64::min);
    println!("{:<20} {stage:<12} {instructions:8.2} {cycles} {:8.0}", "nixpkgs.nix", size as f64 / fastest / 1e6);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("usage: nix DIR [PASSES] [SHOWN]"));
    let passes: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(5);
    let shown: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(15);
    let mut paths = Vec::new();
    files(&dir, &mut paths);
    paths.sort();
    let texts: Vec<(PathBuf, String)> =
        paths.into_iter().filter_map(|p| std::fs::read_to_string(&p).ok().map(|text| (p, text))).collect();

    let (mut both, mut neither) = (Vec::new(), 0usize);
    let (mut ours_alone, mut theirs_alone) = (Vec::new(), Vec::new());
    for (path, text) in &texts {
        let ours = parso_nix::parse(text);
        let theirs = rnix::Root::parse(text);
        match (ours, theirs.errors().is_empty()) {
            (Ok(_), true) => both.push(text.as_str()),
            (Err(_), false) => neither += 1,
            (Err(e), true) => ours_alone.push((path, e.to_string())),
            (Ok(_), false) => theirs_alone.push((path, format!("{:?}", theirs.errors().first()))),
        }
    }
    eprintln!(
        "{} files: {} both take, {} both refuse, {} we refuse alone, {} rnix refuses alone",
        texts.len(),
        both.len(),
        neither,
        ours_alone.len(),
        theirs_alone.len()
    );
    for (who, list) in [("we refuse", &ours_alone), ("rnix refuses", &theirs_alone)] {
        for (path, said) in list.iter().take(shown) {
            eprintln!("  {who}: {}: {said}", path.strip_prefix(&dir).unwrap_or(path).display());
        }
    }
    println!("{}", ours_alone.len() + theirs_alone.len());

    // The lossless tree of every file both take prints back that file.
    {
        let (mut round, mut differ) = (0usize, 0usize);
        for text in &both {
            match parso_nix::lossless(text) {
                Ok(tree) if tree.print() == text.as_bytes() => round += 1,
                other => {
                    differ += 1;
                    if differ <= shown {
                        eprintln!("  lossless differs: {:?}: {:?}", other.err(), text.chars().take(60).collect::<String>());
                    }
                }
            }
        }
        eprintln!("lossless: {round} print back byte for byte, {differ} do not");
    }

    let damage: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    if damage > 0 {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        const PUT: &[u8] = b"{}()[];:=.,\"'$ \n+-?@!/ax1#";
        let (mut same, mut ours, mut theirs, mut printed) = (0usize, 0usize, 0usize, 0usize);
        let mut recovered = (0usize, 0usize, 0usize, 0usize);
        for text in both.iter().filter(|t| !t.is_empty()) {
            for _ in 0..damage {
                let mut bytes = text.as_bytes().to_vec();
                let at = (next() % bytes.len() as u64) as usize;
                let put = PUT[(next() % PUT.len() as u64) as usize];
                match next() % 3 {
                    0 => drop(bytes.remove(at)),
                    1 => bytes.insert(at, put),
                    _ => bytes[at] = put,
                }
                let Ok(damaged) = String::from_utf8(bytes) else { continue };
                let we = parso_nix::parse(&damaged);
                if we.is_err() {
                    // Going on past the errors: every byte kept where each is repaired.
                    let r = parso_nix::parse_recovering(&damaged);
                    recovered.0 += 1;
                    recovered.1 += r.errors.len();
                    match &r.lossless {
                        Some(tree) => {
                            recovered.2 += 1;
                            assert_eq!(tree.print(), damaged.as_bytes(), "a repaired tree prints back its text");
                            recovered.3 += r.tree.is_some() as usize;
                        }
                        None => {}
                    }
                }
                let they = rnix::Root::parse(&damaged).errors().is_empty();
                match (we, they) {
                    (Ok(_), true) | (Err(_), false) => same += 1,
                    (Err(e), true) => {
                        ours += 1;
                        if printed < shown {
                            printed += 1;
                            let from = damaged.char_indices().map(|(i, _)| i).filter(|i| *i + 30 >= e.offset().unwrap_or(0)).next().unwrap_or(0);
                            let near: String = damaged[from..].chars().take(60).collect();
                            eprintln!("  we refuse: {e}: {near:?}");
                        }
                    }
                    (Ok(_), false) => {
                        theirs += 1;
                        if printed < shown {
                            printed += 1;
                            let near: String = damaged[damaged.char_indices().map(|(i, _)| i).filter(|i| *i + 30 >= at).next().unwrap_or(0)..].chars().take(60).collect();
                            eprintln!("  rnix refuses: {:?}: {near:?}", rnix::Root::parse(&damaged).errors().first());
                        }
                    }
                }
            }
        }
        eprintln!("damaged: {same} alike, {ours} we refuse alone, {theirs} rnix refuses alone");
        eprintln!(
            "recovered: of {} refused, {} errors said, {} repaired whole (lossless printed back), {} with a typed tree",
            recovered.0, recovered.1, recovered.2, recovered.3
        );
        return;
    }

    let size: usize = both.iter().map(|t| t.len()).sum();
    if size == 0 || passes == 0 {
        return;
    }
    eprintln!("{} files both take, {size} bytes", both.len());
    row("scan", size, passes, || {
        for text in &both {
            black_box(parso_nix::grammar::nix::token::structural(black_box(text)).unwrap());
        }
    });
    // The tokens the rules see, lexed once: what the tables and the fold cost apart.
    let lexed: Vec<(Vec<u8>, Vec<(u32, u32)>)> = both
        .iter()
        .map(|text| {
            use parso_nix::grammar::nix::token::{K_Block, K_EndLine, K_Hash, K_Words};
            let scan = parso_nix::grammar::nix::token::structural_open(text).unwrap().0;
            let keep = |k: &u8| ![K_Block, K_EndLine, K_Hash, K_Words].contains(k);
            let spans = scan.kinds.iter().zip(&scan.spans).filter(|(k, _)| keep(k)).map(|(_, s)| *s).collect();
            (scan.kinds.iter().copied().filter(keep).collect(), spans)
        })
        .collect();
    let tokens: usize = lexed.iter().map(|(k, _)| k.len()).sum();
    eprintln!("{tokens} tokens the rules see, {:.2} bytes a token", size as f64 / tokens as f64);
    row("tape", size, passes, || {
        let mut tape = Vec::new();
        for (kinds, _) in &lexed {
            tape.clear();
            parso_nix::grammar::nix::grammar::parse_kinds(black_box(kinds), &mut tape).unwrap();
        }
        black_box(tape.len());
    });
    {
        let mut tape = Vec::new();
        let reductions: usize = lexed
            .iter()
            .map(|(kinds, _)| {
                tape.clear();
                parso_nix::grammar::nix::grammar::parse_kinds(kinds, &mut tape).unwrap();
                tape.len()
            })
            .sum();
        eprintln!("{reductions} reductions, {:.2} a token", reductions as f64 / tokens as f64);
    }
    row("tree", size, passes, || {
        for text in &both {
            black_box(parso_nix::parse(black_box(text)).unwrap());
        }
    });
    // The same tree with no places in it.
    row("tree ()", size, passes, || {
        for text in &both {
            black_box(parso_nix::syntax::parse_as::<()>(black_box(text)).unwrap());
        }
    });
    row("lossless", size, passes, || {
        for text in &both {
            black_box(parso_nix::lossless(black_box(text)).unwrap());
        }
    });
    row("rnix", size, passes, || {
        for text in &both {
            black_box(rnix::Root::parse(black_box(text)));
        }
    });
}
