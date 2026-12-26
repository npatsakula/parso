//! `parso`: see the crate's documentation, or `parso --help`.

use std::io::{IsTerminal, Read, Write};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let read = |path: &str| -> std::io::Result<Vec<u8>> {
        match path {
            "-" => {
                let mut bytes = Vec::new();
                std::io::stdin().read_to_end(&mut bytes)?;
                Ok(bytes)
            }
            _ => std::fs::read(path),
        }
    };
    let color = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let config = parso_core::diagnostic::Config { color, ..Default::default() };
    let out = parso_cli::run(&args, &parso_cli::Env { read: &read, config });
    // A closed pipe is no error of ours.
    let _ = std::io::stdout().write_all(out.stdout.as_bytes());
    let _ = std::io::stderr().write_all(out.stderr.as_bytes());
    std::process::exit(out.code as i32);
}
