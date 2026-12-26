//! A web server's access log, summed up: requests and bytes a status.
//!
//! ```text
//! cargo run --release --features macros --example logs -- access.log
//! tail -f access.log | cargo run --release --features macros --example logs
//! ```
//!
//! A file is read whole and its lines shared out among the threads the
//! machine has; with no file, standard input is read a line at a time.
//! A line that is no record is said, with where, and the rest are read.

use parso::record::{line_of, lines, records, Scan};
use std::collections::BTreeMap;
use std::net::IpAddr;

/// One line, in the "combined" format most servers write by default.
#[derive(Scan)]
#[scan("{client} - {user} [{time}] \"{request}\" {status} {bytes} \"{referer}\" \"{agent}\"")]
#[allow(dead_code)]
struct Access<'a> {
    client: IpAddr,
    user: &'a str,
    time: &'a str,
    request: &'a str,
    status: u16,
    /// `-` where nothing was sent.
    #[scan(none = "-")]
    bytes: Option<u64>,
    referer: &'a str,
    agent: &'a str,
}

/// Requests and bytes by status.
#[derive(Default)]
struct Sums(BTreeMap<u16, (u64, u64)>);

impl Sums {
    fn add(&mut self, access: &Access) {
        let (requests, bytes) = self.0.entry(access.status).or_default();
        *requests += 1;
        *bytes += access.bytes.unwrap_or(0);
    }

    fn merge(&mut self, other: Sums) {
        for (status, (requests, bytes)) in other.0 {
            let sum = self.0.entry(status).or_default();
            *sum = (sum.0 + requests, sum.1 + bytes);
        }
    }
}

fn main() -> std::io::Result<()> {
    let mut sums = Sums::default();
    match std::env::args().nth(1) {
        Some(path) => {
            let log = std::fs::read(path)?;
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
            let parts = std::thread::scope(|scope| {
                let running: Vec<_> = records::<Access>(&log)
                    .split(threads)
                    .into_iter()
                    .map(|part| {
                        let log = &log;
                        scope.spawn(move || {
                            let mut sums = Sums::default();
                            for line in part {
                                match line {
                                    Ok(access) => sums.add(&access),
                                    Err(e) => eprintln!("line {}: {e}", line_of(log, e.offset().unwrap_or(0))),
                                }
                            }
                            sums
                        })
                    })
                    .collect();
                running.into_iter().map(|thread| thread.join().expect("a thread that sums")).collect::<Vec<_>>()
            });
            parts.into_iter().for_each(|part| sums.merge(part));
        }
        None => {
            let mut input = lines(std::io::stdin().lock());
            while let Some(line) = input.read::<Access>() {
                match line {
                    Ok(access) => sums.add(&access),
                    Err(e) => eprintln!("{e}"),
                }
            }
        }
    }
    println!("status  requests         bytes");
    for (status, (requests, bytes)) in sums.0 {
        println!("{status:>6} {requests:>9} {bytes:>13}");
    }
    Ok(())
}
