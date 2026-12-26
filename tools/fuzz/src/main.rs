//! `parso-fuzz <format|all> <seconds>`, `SEED` in the environment for
//! another run than the last: each format's reads fuzzed for that long.

mod fuzz;
mod targets;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(which), Some(secs)) = (args.get(1), args.get(2).and_then(|s| s.parse().ok())) else {
        eprintln!("usage: parso-fuzz <{}|all> <seconds>", targets::ALL.join("|"));
        std::process::exit(2);
    };
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x9e37_79b9_7f4a_7c15);
    let names = match which.as_str() {
        "all" => targets::ALL.to_vec(),
        one => vec![one],
    };
    let mut failed = false;
    for name in names {
        match targets::run(name, secs, seed) {
            Some((said, panics)) => {
                println!("{said}");
                failed |= panics > 0;
            }
            None => {
                eprintln!("no format {name}");
                failed = true;
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
