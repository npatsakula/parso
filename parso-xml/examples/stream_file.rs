//! A window driver written by hand over [`Xml::events_stream`], the loop
//! [`Xml::events_reader`] has built in (docs/streaming.md). This
//! binary reads a document from a file (or stdin) through a fixed
//! 8 KiB window with the caller-side keep-and-grow policy, printing
//! one line per event. The cursor owns no buffer; this file does.
//!
//!   cargo run -p parso-xml --release --example stream_file -- doc.xml

use parso_xml::{Error, Event, EventStep, Xml};
use std::io::Read;

const WINDOW: usize = 8 * 1024;

#[cfg_attr(test, allow(dead_code))]
fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: stream_file <doc.xml>");
        std::process::exit(2);
    });
    let file = std::fs::File::open(&path).expect("open");
    if let Err(e) = drive(file, WINDOW, |e| println!("{e:?}")) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

/// Every event of `src` to `each`, through a window of `window` bytes
/// that grows when a token outruns it.
fn drive(mut src: impl Read, window: usize, mut each: impl FnMut(Event<'_>)) -> Result<(), Error> {
    let xml = Xml::new();
    let mut cur = xml.events_stream();

    // The caller-owned window: everything the contract needs lives in
    // this function — the buffer, the refill, the keep-from-carry.
    let mut buf = vec![0u8; window];
    let mut base = 0u64;
    let mut filled = 0usize;
    let mut eof = false;
    loop {
        // Fill the window from the stream.
        while filled < buf.len() && !eof {
            let n = src.read(&mut buf[filled..]).expect("read");
            if n == 0 {
                eof = true;
            } else {
                filled += n;
            }
        }
        match cur.next_event_step(&buf[..filled], base, eof)? {
            EventStep::Event(e) => each(e),
            EventStep::Done => return Ok(()),
            EventStep::NeedInput { carry_from } => {
                // Keep from the carry, slide, refill.
                let keep = (carry_from - base) as usize;
                buf.copy_within(keep..filled, 0);
                filled -= keep;
                base = carry_from;
                if filled == buf.len() {
                    // The event in progress fills the whole window and
                    // still wants more: the token outran the policy —
                    // grow, or the refill adds nothing and this loops.
                    buf.resize(buf.len() * 2, 0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text run longer than the window with bytes behind it: the
    /// window was grown only at the end of the stream, and this looped
    /// forever.
    #[test]
    fn a_token_longer_than_the_window_mid_stream_grows_it() {
        let doc = format!("<a>{}</a><!-- after -->", "x".repeat(20_000));
        let mut texts = Vec::new();
        drive(doc.as_bytes(), 64, |e| {
            if let Event::Text(t) = e {
                texts.push(t.len());
            }
        })
        .unwrap();
        assert_eq!(texts, [20_000]);
    }
}
