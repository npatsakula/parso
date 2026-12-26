//! Records: lines of fields, read into types.
//!
//! For logs and other text that is a line a record, where `sed` and a
//! regex are what one reaches for. A record is a struct and a pattern,
//! the line as it is written with a `{field}` where each field stands:
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! use parso::record::{records, Print, Scan};
//! use std::net::Ipv4Addr;
//!
//! #[derive(Scan, Print, Debug, PartialEq)]
//! #[scan("{ip} - {user} [{time}] \"{request}\" {status} {bytes}")]
//! struct Access<'a> {
//!     ip: Ipv4Addr,
//!     user: &'a str,
//!     time: &'a str,
//!     request: &'a str,
//!     status: u16,
//!     #[scan(none = "-")]
//!     bytes: Option<u64>,
//! }
//!
//! let log = b"203.0.113.9 - alice [14/Nov/2026:10:02:31 +0000] \"GET /items?id=7 HTTP/1.1\" 200 5123\n\
//!             203.0.113.9 - -     [14/Nov/2026:10:02:32 +0000] \"GET /favicon.ico HTTP/1.1\" 404 -\n\
//!             203.0.113.9 - bob   [14/Nov/2026:10:02:33 +0000] \"GET /items HTTP/1.1\" OK 12\n";
//! let mut lines = records::<Access>(log);
//! let first = lines.next().unwrap().unwrap();
//! assert_eq!((first.ip, first.user, first.status, first.bytes), (Ipv4Addr::new(203, 0, 113, 9), "alice", 200, Some(5123)));
//! assert_eq!(lines.next().unwrap().unwrap().bytes, None);
//! // A line that doesn't read is its own error, and the next line is read.
//! let error = lines.next().unwrap().unwrap_err();
//! assert_eq!(error.to_string(), "syntax error at byte 239: expected a number, found `OK 12` in `status`");
//! assert!(lines.next().is_none());
//!
//! let mut out = Vec::new();
//! first.print(&mut out);
//! assert_eq!(out, &log[..log.iter().position(|&b| b == b'\n').unwrap()]);
//! # }
//! ```
//!
//! # The pattern
//!
//! - A **space** is one or more spaces or tabs, so columns padded for
//!   the eye read without saying so. It is written back as one space.
//! - Anything else outside braces is a **literal**, taken exactly. A
//!   brace itself is `{{` or `}}`.
//! - `{name}` is the **field** of that name. Every field of the struct
//!   is in the pattern once.
//!
//! # A field
//!
//! How a field is read is its type's to say, and there are two ways.
//!
//! **Text is ended by what follows it.** A `&str`, a `&[u8]` or a
//! `String` runs to the space after it in the pattern, to the literal
//! after it, `[{time}]` taking everything up to the `]`, or as the last
//! thing in the pattern to the end of the line. Under
//! `#[scan(with = path)]` a field of any type is ended the same way,
//! and `path` is called with its text: `str::parse`, a function of
//! one's own, `parso::json::read` for a payload that is JSON. Its error
//! is the record's, at the field. `with_bytes = path` is the same for a
//! function of the bytes, which need not be text. To write such a field
//! where its type is no [`Print`], `print = path` names what does,
//! [`display`] for a type that is `Display`:
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! use parso::record::{Print, Scan};
//! use std::net::SocketAddr;
//!
//! #[derive(Scan, Print)]
//! #[scan("{peer} {state}")]
//! struct Conn<'a> {
//!     #[scan(with = str::parse, print = parso::record::display)]
//!     peer: SocketAddr,
//!     state: &'a str,
//! }
//!
//! let conn: Conn = parso::record::scan(b"10.0.0.1:443 open").unwrap();
//! let mut line = Vec::new();
//! conn.print(&mut line);
//! assert_eq!(line, b"10.0.0.1:443 open");
//! # }
//! ```
//!
//! **Any other type ends itself**, and is a [`Scan`]: the integers and
//! the floats, `bool`, `IpAddr` and its two kinds, another record, an
//! enum of keywords, and with the `json` feature `parso::json::Inline`,
//! a JSON value wherever in the line it stands. `Option<T>` needs the literal that
//! stands for `None`, `#[scan(none = "-")]`.
//!
//! # What is refused
//!
//! A record can't be read two ways, and one that could is refused where
//! it is compiled, with the field named. Two numbers side by side:
//!
//! ```compile_fail
//! #[derive(parso::record::Scan)]
//! #[scan("{hours}{minutes}")]
//! struct Time { hours: u8, minutes: u8 }
//! ```
//!
//! ```text
//! error[E0080]: evaluation panicked: `hours` can run into what follows it, `minutes`:
//!               put between them a literal no `hours` goes on with
//! ```
//!
//! The rule is one, [`apart`]: what follows a field that ends itself
//! begins with no byte the field could go on with. It is asked of the
//! types by their [`Scan::FIRST`] and [`Scan::CONTINUE`], so it holds
//! for a type of one's own and for a record inside a record. Text with
//! nothing after it to end it is refused too:
//!
//! ```compile_fail
//! #[derive(parso::record::Scan)]
//! #[scan("{key}{value}")]
//! struct Pair<'a> { key: &'a str, value: &'a str }
//! ```
//!
//! and a `none` a value could begin as:
//!
//! ```compile_fail
//! #[derive(parso::record::Scan)]
//! #[scan("{size}")]
//! struct Size { #[scan(none = "0")] size: Option<u64> }
//! ```
//!
//! A record of a type parameter, `struct Setting<'a, T> { key: &'a str,
//! value: T }`, is asked the same of each type it is made with, and is
//! refused where that one is used.
//!
//! # A line that is one of several
//!
//! An enum has a pattern a variant, and a tuple variant's fields are
//! `{0}`, `{1}`. A variant of nothing but a literal is a keyword, so an
//! enum of those is a field's type like any other:
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! use parso::record::{records, Scan};
//!
//! #[derive(Scan, Debug, PartialEq, Clone, Copy)]
//! enum Level {
//!     #[scan("INFO")]
//!     Info,
//!     #[scan("WARN")]
//!     Warn,
//!     #[scan("ERROR")]
//!     Error,
//! }
//!
//! #[derive(Scan, Debug, PartialEq)]
//! enum Line<'a> {
//!     #[scan("{time} {level} [{thread}] {message}")]
//!     Entry { time: &'a str, level: Level, thread: &'a str, message: &'a str },
//!     #[scan("--- restart {0} ---")]
//!     Restart(u32),
//!     /// What is none of the rest: a stack trace's line.
//!     #[scan(other)]
//!     Other(&'a str),
//! }
//!
//! let log = b"10:02:31 WARN [worker-3] retrying, attempt 2 of 5\n\
//!             \tat Pool.acquire(Pool.java:71)\n\
//!             --- restart 12 ---\n";
//! let lines: Vec<Line> = records(log).collect::<Result<_, _>>().unwrap();
//! assert_eq!(lines[0], Line::Entry { time: "10:02:31", level: Level::Warn, thread: "worker-3", message: "retrying, attempt 2 of 5" });
//! assert_eq!(lines[1], Line::Other("\tat Pool.acquire(Pool.java:71)"));
//! assert_eq!(lines[2], Line::Restart(12));
//! # }
//! ```
//!
//! No line is two variants, and that is shown where the enum is
//! compiled, from the patterns: `Entry` and `Restart` above are apart
//! because where the one has a `Level` the other has a number, and no
//! `Level` begins as a number does. Where it can't be shown the enum is
//! refused, with the two variants named and why. Here `# a=1` is both:
//!
//! ```compile_fail
//! #[derive(parso::record::Scan)]
//! enum Line<'a> {
//!     #[scan("{key}={value}")]
//!     Pair { key: &'a str, value: u32 },
//!     #[scan("# {0}")]
//!     Comment(&'a str),
//! }
//! ```
//!
//! ```text
//! error: a line can be both `Pair` and `Comment`: `key` is text, and text can be anything.
//!        If that is meant, put the one to try first first and say `#[scan(ordered)]` on the enum
//! ```
//!
//! `#[scan(ordered)]` on the enum gives the proof up: the variants are
//! tried in the order written and the first that reads is the line.
//! `#[scan(other)]` is the variant for a line that is none of the rest,
//! the whole line as text; with one, a line is another variant only if
//! it is all of that variant. A keyword that is the beginning of
//! another, `INFO` and `INFORM`, is no ambiguity: the longer is tried
//! first, and the enum's [`Scan::CONTINUE`] has the `R` in it.
//!
//! Where no variant reads, the error is of the one that read furthest,
//! and where none read a byte, the enum's: `expected INFO, WARN or
//! ERROR`, or what `#[scan(what = "a level")]` on it says.
//!
//! # CSV
//!
//! A CSV row is a record with no pattern: `#[scan(csv)]` on a struct,
//! its fields the columns in order, `#[scan(csv = ";")]` for another
//! delimiter. Any cell may be in quotes, and in quotes may hold the
//! delimiter, a newline, and a quote written twice. Text is the cell as
//! it stands, a `Cow<str>` or a `String` where a quote may be written
//! twice in it and a `&str` where not; any other type is read from the
//! whole cell as it is in a pattern, or made by `with`. An `Option` is
//! `None` for a cell of nothing, or for its `none = "NA"`.
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! use parso::record::{csv, Print, Scan};
//! use std::borrow::Cow;
//!
//! #[derive(Scan, Print, Debug, PartialEq)]
//! #[scan(csv)]
//! struct City<'a> {
//!     name: Cow<'a, str>,
//!     #[scan(column = "Country code")]
//!     country: &'a str,
//!     population: u64,
//!     note: Option<&'a str>,
//! }
//!
//! let file = "name,Country code,population,note\n\
//!             Oslo,NO,709037,capital\n\
//!             \"Washington, D.C.\",US,689545,\n";
//! let cities: Vec<City> = csv::rows(file.as_bytes()).unwrap().map(Result::unwrap).collect();
//! assert_eq!(cities[1], City { name: "Washington, D.C.".into(), country: "US", population: 689545, note: None });
//!
//! let mut out = Vec::new();
//! csv::header::<City>(&mut out);
//! for city in &cities {
//!     city.print(&mut out);
//!     out.push(b'\n');
//! }
//! assert_eq!(out, file.as_bytes());
//! # }
//! ```
//!
//! [`csv::rows`] reads the rows after a header, and the header's names
//! say which column is which field: a file may have its columns in
//! another order and more of them than the struct has fields, and may
//! be without one whose field is an `Option`. A field with no column,
//! or a column named twice, is refused at the header. A file with no
//! header is [`records`], its cells the fields in order.
//!
//! # Reading
//!
//! - [`scan`] reads one record, a line.
//! - [`records`] reads a buffer of them, a file read whole or mapped,
//!   one at a time and keeping nothing. [`Records::split`] cuts it at
//!   line ends for as many threads, and [`line_of`] turns an error's
//!   byte into its line.
//! - [`lines`] reads a stream, standard input or a pipe, holding one
//!   line at a time:
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! use parso::record::{lines, Scan};
//!
//! #[derive(Scan)]
//! #[scan("{name}: {took}ms")]
//! struct Step<'a> {
//!     name: &'a str,
//!     took: f64,
//! }
//!
//! let piped = &b"fetch: 12.5ms\nparse: fast\nwrite: 3ms\n"[..];
//! let mut input = lines(piped); // `std::io::stdin().lock()`, a `BufReader` of a file
//! let (mut total, mut slowest) = (0.0, String::new());
//! while let Some(step) = input.read::<Step>() {
//!     match step {
//!         Ok(step) => {
//!             total += step.took;
//!             if step.took > 10.0 {
//!                 slowest = step.name.to_string();
//!             }
//!         }
//!         Err(e) => assert_eq!(e.to_string(), "line 2: syntax error at byte 21: expected a number, found `fast` in `took`"),
//!     }
//! }
//! assert_eq!((total, slowest.as_str()), (15.5, "fetch"));
//! # }
//! ```
//!
//! `examples/logs.rs` is a program of both: a web server's log summed
//! by status, from a file on every core or from standard input.

pub use parso_core::record::*;
#[cfg(feature = "macros")]
pub use parso_macros::{Print, Scan};
