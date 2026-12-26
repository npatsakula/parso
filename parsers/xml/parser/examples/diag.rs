//! One-shot diagnosis of the events path: where the time goes, and
//! what the walk pays per event. Run:
//!
//!   cargo run -p parso-xml --release --example diag -- [iters]
//!
//! With `iters` high (default 200) the events loop dominates the
//! process, so `perf record -F 999 target/release/examples/diag 200`
//! gives a clean function-level profile of exactly that phase.

use parso_xml::{Event, Xml};
use std::borrow::Cow;
use std::time::Instant;

/// The bench document (parsers/xml/parser/benches/xml.rs's `doc`, verbatim):
/// ~1.1 MB, entries of tags + attributes + text + entities + CDATA.
fn doc(entries: usize) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!-- a bench document -->\n");
    out.push_str("<library updated=\"2026-10-30\" xmlns:x=\"urn:x\">\n");
    for i in 0..entries {
        let esc = if i % 3 == 0 {
            "quote &amp; &lt;whims&gt;"
        } else if i % 3 == 1 {
            "apos &apos; &quot;done&quot;"
        } else {
            "plain text &amp; more"
        };
        out.push_str(&format!(
            "  <book id=\"{i}\" available=\"{}\" x:shelf=\"s{}\">\n\
             \x20   <title>Title {i}: {esc}</title>\n\
             \x20   <author>Author {} &amp; Co</author>\n\
             \x20   <pages>{}</pages>\n\
             \x20   <note><![CDATA[raw <b> & {} ]]></note>\n\
             \x20   <abstract>First &quot;word&quot; and a longer run of \
             ordinary text for the {i}-th entry, mixed with entities &amp;\
             amp; numbers {} and {} .</abstract>\n\
             \x20 </book>\n",
            i % 2 == 0,
            i % 9,
            i % 97,
            100 + i % 800,
            i % 13,
            i % 29,
            (i * i) % 101,
        ));
    }
    out.push_str("</library>\n");
    out
}

fn min_of<T>(n: usize, mut f: impl FnMut() -> T) -> std::time::Duration {
    let mut best = std::time::Duration::MAX;
    for _ in 0..n {
        let t = Instant::now();
        let _ = f();
        let d = t.elapsed();
        if d < best {
            best = d;
        }
    }
    best
}

/// The entity-free twin: same shape, every escape replaced by plain
/// words — the tier-two borrowing tier's natural habitat.
fn doc_plain(entries: usize) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!-- a bench document -->\n");
    out.push_str("<library updated=\"2026-10-30\" xmlns:x=\"urn:x\">\n");
    for i in 0..entries {
        out.push_str(&format!(
            "  <book id=\"{i}\" available=\"{}\" x:shelf=\"s{}\">\n\
             \x20   <title>Title {i}: just plain words here</title>\n\
             \x20   <author>Author {} and Company</author>\n\
             \x20   <pages>{}</pages>\n\
             \x20   <note><![CDATA[raw <b> & {} ]]></note>\n\
             \x20   <abstract>First word and a longer run of ordinary \
             text for the {i}-th entry, mixed with plain numbers {} and {} .</abstract>\n\
             \x20 </book>\n",
            i % 2 == 0,
            i % 9,
            i % 97,
            100 + i % 800,
            i % 13,
            i % 29,
            (i * i) % 101,
        ));
    }
    out.push_str("</library>\n");
    out
}

fn main() {
    let iters: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    let text = doc(6_000);
    let xml = Xml::new();
    println!("document: {} bytes", text.len());

    // ---- Token histogram: what the scanner produces ----
    let spans = parso_xml::grammar::xmllex::structural(&text).unwrap();
    let mut words = 0u64;
    let mut ws = 0u64;
    let mut entities = 0u64;
    let mut markup = 0u64;
    for (&(start, end), &k) in spans.spans.iter().zip(&spans.kinds) {
        match parso_xml::grammar::xmllex::kind_of(k as usize) {
            parso_xml::grammar::xmllex::XmlLex::Text => words += 1,
            parso_xml::grammar::xmllex::XmlLex::Entity => entities += 1,
            _ => {
                if end - start == 1 {
                    let b = text.as_bytes()[start as usize];
                    if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                        ws += 1;
                        continue;
                    }
                }
                markup += 1;
            }
        }
    }
    println!(
        "tokens: {} total = {} Words + {} ws + {} entities + {} markup",
        spans.spans.len(),
        words,
        ws,
        entities,
        markup
    );

    // ---- Event histogram: what the walk produces and pays ----
    let mut start_tags = 0u64;
    let mut end_tags = 0u64;
    let mut text_events = 0u64;
    let mut text_borrowed = 0u64;
    let mut text_bytes_borrowed = 0u64;
    let mut text_bytes_owned = 0u64;
    let _text_bytes_ws = 0u64;
    let mut attrs_total = 0u64;
    let mut attr_hist = [0u64; 4]; // 0, 1, 2, 3+
    let mut comments = 0u64;
    let mut cdata = 0u64;
    let mut pis = 0u64;
    {
        let mut ev = xml.events(&text);
        while let Some(e) = ev.next_event().expect("walks") {
            match e {
                Event::StartTag { attrs, .. } => {
                    start_tags += 1;
                    attrs_total += attrs.len() as u64;
                    attr_hist[attrs.len().min(3)] += 1;
                }
                Event::EndTag { .. } => end_tags += 1,
                Event::Text(t) => {
                    text_events += 1;
                    match t {
                        Cow::Borrowed(s) => {
                            text_borrowed += 1;
                            text_bytes_borrowed += s.len() as u64;
                        }
                        Cow::Owned(s) => text_bytes_owned += s.len() as u64,
                    }
                }
                Event::Comment(_) => comments += 1,
                Event::Cdata(_) => cdata += 1,
                Event::PI { .. } => pis += 1,
            }
        }
    }
    let ws_total = text.len() as u64
        - spans
            .spans
            .iter()
            .map(|&(s, e)| (e - s) as u64)
            .sum::<u64>()
        - 0; // leftover estimate below
    println!(
        "events: {start_tags} StartTag ({attrs_total} attrs: {}×0 {}×1 {}×2 {}×3+), \
         {end_tags} EndTag, {text_events} Text \
         ({text_borrowed} borrowed, {} B; {} owned, {} B), \
         {comments} Comment, {cdata} Cdata, {pis} PI",
        attr_hist[0], attr_hist[1], attr_hist[2], attr_hist[3],
        text_bytes_borrowed, text_events - text_borrowed, text_bytes_owned,
    );
    println!("          (attrs vector allocations: {start_tags})");
    let _ = ws_total;

    // ---- Phase timings (min of `iters`) ----
    let n = iters;
    let lex = min_of(n, || parso_xml::grammar::xmllex::structural(&text).unwrap().spans.len());
    let structural = min_of(
        n,
        || parso_xml::grammar::xmllex::structural(&text).unwrap().spans.len(),
    );
    let mut ev_count = 0usize;
    let events = min_of(n, || {
        let mut ev = xml.events(&text);
        let mut c = 0usize;
        while let Some(e) = ev.next_event().expect("walks") {
            let _ = e;
            c += 1;
        }
        ev_count = c;
        c
    });
    let dom = min_of(n / 4 + 1, || {
        xml.dom(&text).unwrap().root.name.len()
    });
    // quick-xml control
    let mut quick_count = 0usize;
    let quick = min_of(n, || {
        use quick_xml::events::Event as Q;
        let mut reader = quick_xml::Reader::from_str(&text);
        reader.config_mut().trim_text(false);
        let mut c = 0usize;
        loop {
            match reader.read_event() {
                Ok(Q::Eof) | Err(_) => break,
                _ => c += 1,
            }
        }
        quick_count = c;
        c
    });
    let _ = quick;

    let us = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    let total = us(events);
    println!("\nphase timings (min of {n}):");
    println!("  lex (emitted scan)   {:>8.3} ms  ({:.0}% of events)", us(lex), 100.0 * us(lex) / total);
    println!("  structural           {:>8.3} ms  ({:.0}%)", us(structural), 100.0 * us(structural) / total);
    println!(
        "  events (scan+walk)   {:>8.3} ms   = {:.2}x quick-xml ({:.3} ms, {} events; ours {})",
        total,
        total / us(quick),
        us(quick),
        quick_count,
        ev_count
    );
    println!("  walk only            {:>8.3} ms  ({:.0}% of events)", total - us(lex), 100.0 * (total - us(lex)) / total);
    println!("  dom                  {:>8.3} ms", us(dom));

    // ---- The entity-free twin: where tier-two borrowing pays ----
    let plain = doc_plain(6_000);
    println!("\nentity-free twin: {} bytes", plain.len());
    let mut borrowed = 0u64;
    let mut borrowed_b = 0u64;
    let mut owned = 0u64;
    let mut owned_b = 0u64;
    {
        let mut ev = xml.events(&plain);
        while let Some(e) = ev.next_event().expect("walks") {
            if let Event::Text(t) = e {
                match t {
                    Cow::Borrowed(s) => {
                        borrowed += 1;
                        borrowed_b += s.len() as u64;
                    }
                    Cow::Owned(s) => {
                        owned += 1;
                        owned_b += s.len() as u64;
                    }
                }
            }
        }
    }
    println!(
        "  text: {borrowed} borrowed ({} B), {owned} owned ({} B)",
        borrowed_b, owned_b
    );
    let plain_lex = min_of(n, || parso_xml::grammar::xmllex::structural(&plain).unwrap().spans.len());
    let plain_events = min_of(n, || {
        let mut ev = xml.events(&plain);
        let mut c = 0usize;
        while let Some(e) = ev.next_event().expect("walks") {
            let _ = e;
            c += 1;
        }
        c
    });
    let pu = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    println!(
        "  events: {:.3} ms (scan {:.3} ms, walk {:.3} ms) = {:.2}x quick-xml ({:.3} ms)",
        pu(plain_events),
        pu(plain_lex),
        pu(plain_events) - pu(plain_lex),
        pu(plain_events) / us(quick),
        us(quick)
    );
}
