---
sidebar_position: 3
title: Log & CSV Parsing with Scan
---

# Log & CSV Parsing with `#[derive(Scan, Print)]`

For line-oriented text—web access logs, worker traces, syslog lines, CSV exports—teams usually reach for `regex`, `split_once`, or fragile `sed`/`awk` scripts. `parso::record` (with `features = ["macros"]`) lets you describe a line as a Rust struct and a template string, **checked at compile time to be unambiguous**.

## Quick start: Nginx / Apache combined access log

```rust
use parso::record::{records, Print, Scan};
use std::net::Ipv4Addr;

#[derive(Scan, Print, Debug, PartialEq)]
#[scan("{ip} - {user} [{time}] \"{request}\" {status} {bytes}")]
struct Access<'a> {
    ip: Ipv4Addr,
    user: &'a str,
    time: &'a str,
    request: &'a str,
    status: u16,
    #[scan(none = "-")]
    bytes: Option<u64>,
}

let log = b"203.0.113.9 - alice [14/Nov/2026:10:02:31 +0000] \"GET /items?id=7 HTTP/1.1\" 200 5123\n\
            203.0.113.9 - -     [14/Nov/2026:10:02:32 +0000] \"GET /favicon.ico HTTP/1.1\" 404 -\n\
            203.0.113.9 - bob   [14/Nov/2026:10:02:33 +0000] \"GET /items HTTP/1.1\" OK 12\n";

let mut lines = records::<Access>(log);
let first = lines.next().unwrap().unwrap();
assert_eq!(first.status, 200);
assert_eq!(first.bytes, Some(5123));
assert_eq!(lines.next().unwrap().unwrap().bytes, None);

// Bad lines report their own field and byte offset without stopping the stream
let err = lines.next().unwrap().unwrap_err();
assert_eq!(
    err.to_string(),
    "at `status`: syntax error at byte 239: expected a number, found `OK 12`"
);

// Print round-trips back to the line format
let mut out = Vec::new();
first.print(&mut out);
```

How patterns work:
- A **space** matches one or more spaces or tabs (so aligned columns work automatically), and prints back as a single space.
- Literal text outside braces matches verbatim. Escape literal braces with `{{` and `}}`.
- `{field}` binds to the struct field of the same name. Every field must appear once.
- Text fields (`&str`, `&[u8]`, `String`) run until the literal/space that follows them (or end of line).
- Self-delimiting `Scan` types (`u8`–`u128`, `i8`–`i128`, `f32`/`f64`, `bool`, `IpAddr`, keyword enums, nested records, and `parso::json::Inline` with `features = ["json"]`) stop themselves.
- `Option<T>` requires `#[scan(none = "-")]` (or similar sentinel literal).

## Compile-time unambiguity guarantees

A record that could be split two ways **does not compile**:

```rust
// Compile error: `hours` can run into what follows it, `minutes`
#[derive(parso::record::Scan)]
#[scan("{hours}{minutes}")]
struct Time { hours: u8, minutes: u8 }
```

The same rule catches:
- Adjacent unbounded text fields (`"{key}{value}"`).
- A `#[scan(none = "0")]` sentinel that a valid `u64` could start with.
- Two enum variants that could match the same line (unless you explicitly opt in to ordered first-match with `#[scan(ordered)]`).

## Mixed-format logs with enums

Real logs mix structured entries, lifecycle markers, and multi-line stack traces:

```rust
use parso::record::{records, Scan};

#[derive(Scan, Debug, PartialEq, Clone, Copy)]
enum Level {
    #[scan("INFO")]  Info,
    #[scan("WARN")]  Warn,
    #[scan("ERROR")] Error,
}

#[derive(Scan, Debug, PartialEq)]
enum Line<'a> {
    #[scan("{time} {level} [{thread}] {message}")]
    Entry { time: &'a str, level: Level, thread: &'a str, message: &'a str },
    #[scan("--- restart {0} ---")]
    Restart(u32),
    #[scan(other)]
    Other(&'a str),
}
```

If no variant matches, Parso reports the error from the variant that progressed furthest. Use `#[scan(what = "a level")]` to customize expected wording.

## Custom field parsers & embedded JSON

Attach any parser function with `#[scan(with = path)]` (or `with_bytes = path` for raw bytes) and a printer with `print = path`:

```rust
use parso::record::{Print, Scan};
use std::net::SocketAddr;

#[derive(Scan, Print)]
#[scan("{peer} {state}")]
struct Conn<'a> {
    #[scan(with = str::parse, print = parso::record::display)]
    peer: SocketAddr,
    state: &'a str,
}
```

You can also pass `parso::json::read` for a trailing JSON payload or use `parso::json::Inline` when JSON sits in the middle of a line.

## Parallel files & streaming pipes

- **Whole file / mmap on every core:** `records::<Access>(&log).split(threads)` partitions cleanly on line boundaries with zero copying. Use `line_of(&log, err.offset().unwrap_or(0))` to turn byte offsets into line numbers.
- **Stdin / pipes:** `parso::record::lines(std::io::stdin().lock())` holds one line at a time and prepends `line N: ` to errors.

See [`examples/logs.rs`](https://github.com/npatsakula/parso/blob/master/examples/logs.rs) for a complete multi-threaded aggregator:

```bash
cargo run --release --features macros --example logs -- access.log
tail -f access.log | cargo run --release --features macros --example logs
```

## Typed CSV

Use `#[scan(csv)]` (or `#[scan(csv = ";")]`) to read RFC-style quoted CSV directly into structs:

```rust
use parso::record::{csv, Print, Scan};
use std::borrow::Cow;

#[derive(Scan, Print, Debug, PartialEq)]
#[scan(csv)]
struct City<'a> {
    name: Cow<'a, str>,                  // handles doubled quotes "" without allocating when absent
    #[scan(column = "Country code")]
    country: &'a str,
    population: u64,
    note: Option<&'a str>,               // empty cell (or `none = "NA"`) -> None
}

let cities: Vec<City> = csv::rows(file.as_bytes())?.collect::<Result<_, _>>()?;
```

`csv::rows` maps columns by header name—tolerating reordered or extra columns and missing `Option` columns, while refusing missing required columns or duplicate headers. Use `csv::header::<City>(&mut out)` to write the header back.

## How fast is it?

From `BENCHMARKS.md` (Apple M4 Max, instructions retired per input byte — lower is better):

| Workload | `derive(Scan)` | Alternative |
|---|---:|---|
| Web access log | **13.17** | `nom` 15.74 · `split_once` 16.80 · `combine` 18.04 · `regex` 134.87 |
| CSV of orders | **28.73** | `csv` crate byte records 34.74 |
