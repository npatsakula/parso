//! Rung 3 of docs/streaming.md: the convenience driver as an ADAPTER
//! — nothing here is library surface, and that is the point. This
//! binary reads a document from a file (or stdin) through a fixed
//! 8 KiB window with the caller-side keep-and-grow policy, printing
//! one line per event. The cursor owns no buffer; this file does.
//!
//!   cargo run -p parso-xml --release --example stream_file -- doc.xml

use parso_xml::{EventStep, Xml};
use std::io::Read;

const WINDOW: usize = 8 * 1024;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: stream_file <doc.xml>");
        std::process::exit(2);
    });
    let mut file = std::fs::File::open(&path).expect("open");
    let xml = Xml::new().unwrap();
    let mut cur = xml.events_stream();

    // The caller-owned window: everything the contract needs lives in
    // this function — the buffer, the refill, the keep-from-carry.
    let mut buf = vec![0u8; WINDOW];
    let mut base = 0u64;
    let mut filled = 0usize;
    let mut eof = false;
    loop {
        // Fill the window from the stream.
        while filled < buf.len() && !eof {
            let n = file.read(&mut buf[filled..]).expect("read");
            if n == 0 {
                eof = true;
            } else {
                filled += n;
            }
        }
        match cur.next_event_step(&buf[..filled], base, eof) {
            Ok(EventStep::Event(e)) => println!("{e:?}"),
            Ok(EventStep::Done) => break,
            Ok(EventStep::NeedInput { carry_from }) => {
                // Keep from the carry, slide, refill.
                let keep = (carry_from - base) as usize;
                buf.copy_within(keep..filled, 0);
                filled -= keep;
                base = carry_from;
                if eof && filled < buf.len() {
                    // The stream is exhausted and the event still
                    // wants more: the token outran the policy — grow.
                    buf.resize(buf.len() * 2, 0);
                }
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }
}
