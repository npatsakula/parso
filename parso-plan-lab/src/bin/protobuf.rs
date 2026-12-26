//! What the protobuf wire format costs to read and to write, beside
//! `prost`. The documents are made here, by a generator with a fixed
//! seed, there being no corpus of the format as there is of JSON:
//!
//! - `events`: records of an event log, numbers, strings, a message in each,
//!   a list of strings, numbers packed, a map;
//! - `series`: numbers packed, varints and doubles, two thousand a list;
//! - `tree`: messages in messages, a few fields each, eight deep.
//!
//! Each is one message, read into structs that both crates derive: `prost`
//! by its attributes, ours by the fields' types.
//!
//! Rows: `typed` and `prost-typed`, the struct read; `write` and
//! `prost-write`, the struct written back. There is no row of the tokens
//! alone: which bytes are a message's is the struct's to say, so without
//! one the tokens are those of the outermost message and no more.
//!
//! Before anything is timed each document is read both ways to the same
//! value and written both ways to the same bytes.
//!
//! Figures are instructions a byte and cycles a byte, the least of the passes,
//! the cycles of the passes a performance core did all of, then MB/s by the
//! least time.
//!
//! usage: `protobuf [PASSES]`
use parso_plan_lab::counters;
use parso_protobuf::{ReadProto, WriteProto};
use prost::Message;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::hint::black_box;
use std::time::Instant;

#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct Events {
    #[prost(message, repeated, tag = "1")]
    events: Vec<Event>,
}

#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct Event {
    #[prost(uint64, tag = "1")]
    id: u64,
    #[prost(int64, tag = "2")]
    at: i64,
    #[prost(int32, tag = "3")]
    level: i32,
    #[prost(string, tag = "4")]
    name: String,
    #[prost(string, tag = "5")]
    source: String,
    #[prost(bool, tag = "6")]
    handled: bool,
    #[prost(double, tag = "7")]
    took: f64,
    #[prost(message, optional, tag = "8")]
    user: Option<User>,
    #[prost(string, repeated, tag = "9")]
    tags: Vec<String>,
    #[prost(uint32, repeated, tag = "10")]
    samples: Vec<u32>,
    #[prost(btree_map = "string, string", tag = "11")]
    labels: BTreeMap<String, String>,
    #[prost(bytes = "vec", tag = "12")]
    payload: Vec<u8>,
}

#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct User {
    #[prost(uint64, tag = "1")]
    id: u64,
    #[prost(string, tag = "2")]
    name: String,
    #[prost(string, tag = "3")]
    email: String,
    #[prost(int32, repeated, tag = "4")]
    roles: Vec<i32>,
}

#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct Series {
    #[prost(message, repeated, tag = "1")]
    series: Vec<OneSeries>,
}

#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct OneSeries {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(int64, repeated, tag = "2")]
    times: Vec<i64>,
    #[prost(double, repeated, tag = "3")]
    values: Vec<f64>,
    #[prost(uint32, repeated, tag = "4")]
    counts: Vec<u32>,
}

#[derive(Clone, PartialEq, Message, ReadProto, WriteProto)]
struct Node {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(int64, tag = "2")]
    weight: i64,
    #[prost(bool, tag = "3")]
    open: bool,
    #[prost(message, repeated, tag = "4")]
    children: Vec<Node>,
}

/// Numbers that are the same every run.
struct Seeded(u64);

impl Seeded {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn word(&mut self, most: u64) -> String {
        (0..1 + self.below(most)).map(|_| (b'a' + self.below(26) as u8) as char).collect()
    }
}

fn events(seed: &mut Seeded) -> Events {
    let event = |seed: &mut Seeded, id: u64| Event {
        id,
        at: 1_700_000_000_000 + id as i64 * 37,
        level: seed.below(5) as i32,
        name: format!("{}.{}", seed.word(8), seed.word(12)),
        source: format!("/srv/{}/{}.rs", seed.word(6), seed.word(10)),
        handled: seed.below(2) == 1,
        took: seed.below(100_000) as f64 / 7.0,
        user: (seed.below(4) != 0).then(|| User {
            id: seed.next() >> 20,
            name: format!("{} {}", seed.word(7), seed.word(9)),
            email: format!("{}@{}.example", seed.word(8), seed.word(6)),
            roles: (0..seed.below(4)).map(|_| seed.below(40) as i32).collect(),
        }),
        tags: (0..seed.below(4)).map(|_| seed.word(8)).collect(),
        samples: (0..seed.below(12)).map(|_| seed.below(1 << 20) as u32).collect(),
        labels: (0..seed.below(3)).map(|_| (seed.word(6), seed.word(14))).collect(),
        payload: (0..seed.below(48)).map(|_| seed.next() as u8).collect(),
    };
    Events { events: (0..9_000).map(|id| event(seed, id)).collect() }
}

fn series(seed: &mut Seeded) -> Series {
    let one = |seed: &mut Seeded| OneSeries {
        name: seed.word(16),
        times: (0..2_000).map(|at| 1_700_000_000 + at * 60).collect(),
        values: (0..2_000).map(|_| seed.below(1_000_000) as f64 / 1000.0).collect(),
        counts: (0..2_000).map(|_| seed.below(3_000) as u32).collect(),
    };
    Series { series: (0..40).map(|_| one(seed)).collect() }
}

fn tree(seed: &mut Seeded, depth: u32) -> Node {
    Node {
        name: seed.word(12),
        weight: seed.below(1 << 30) as i64 - (1 << 29),
        open: seed.below(2) == 1,
        children: if depth == 0 { Vec::new() } else { (0..2 + seed.below(3)).map(|_| tree(seed, depth - 1)).collect() },
    }
}

fn row(doc: &str, stage: &str, size: usize, passes: usize, mut f: impl FnMut()) {
    if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
        return;
    }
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
    println!("{doc:<20} {stage:<12} {instructions:8.2} {cycles} {:8.0}", size as f64 / fastest / 1e6);
}

fn rows<T>(name: &str, message: &T, passes: usize)
where
    T: Message + Default + PartialEq + Debug + parso_protobuf::Write<parso_protobuf::Proto> + for<'i> parso_protobuf::Read<'i, parso_protobuf::Proto>,
{
    let bytes = message.encode_to_vec();
    assert!(parso_protobuf::write(message) == bytes, "{name}: written otherwise than `prost` writes it");
    let ours: T = parso_protobuf::read(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(ours == *message && T::decode(&bytes[..]).unwrap() == *message, "{name}: read as another value");
    let n = bytes.len();
    eprintln!("{name}: {n} bytes");

    row(name, "typed", n, passes, || {
        black_box(parso_protobuf::read::<T>(black_box(&bytes)).unwrap());
    });
    row(name, "prost-typed", n, passes, || {
        black_box(T::decode(black_box(&bytes[..])).unwrap());
    });
    row(name, "write", n, passes, || {
        black_box(parso_protobuf::write(black_box(message)));
    });
    row(name, "prost-write", n, passes, || {
        black_box(black_box(message).encode_to_vec());
    });
}

fn main() {
    let passes = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(9);
    let mut seed = Seeded(0x9E37_79B9_7F4A_7C15);
    rows("events.pb", &events(&mut seed), passes);
    rows("series.pb", &series(&mut seed), passes);
    rows("tree.pb", &tree(&mut seed, 8), passes);
}
