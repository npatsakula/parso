//! XML benchmarks: the event walk (flagship), DOM, the grammar path,
//! bare lexing, and handle construction — against quick-xml's event
//! reader as the oracle over the same document.
//!
//! Run with `cargo bench -p parso-xml --bench xml`.

use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use criterion::black_box;
use criterion::criterion_group;
use criterion::criterion_main;
use criterion::profiler::Profiler;
use criterion::Criterion;
use criterion::Throughput;
use parso_xml::Xml;

/// gperftools hook, active only under `--profile-time` (see
/// parso-json/benches/json.rs).
struct Gperf;

impl Profiler for Gperf {
    fn start_profiling(&mut self, benchmark_id: &str, _dir: &std::path::Path) {
        let name = benchmark_id.replace(['/', '\\', ' '], "_");
        cpuprofiler::PROFILER
            .lock()
            .unwrap()
            .start(format!("{name}.pb"))
            .expect("profiler start");
    }

    fn stop_profiling(&mut self, _benchmark_id: &str, _dir: &std::path::Path) {
        cpuprofiler::PROFILER
            .lock()
            .unwrap()
            .stop()
            .expect("profiler stop");
    }
}

/// A mixed-content catalog: elements with attributes, text runs with
/// entities, CDATA, comments, PIs — ~1 MB, deterministic.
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

fn count_events_xml(xml: &Xml, input: &str) -> usize {
    let mut events = xml.events(input);
    let mut n = 0usize;
    while let Some(e) = events.next_event().unwrap() {
        n += match e {
            parso_xml::Event::StartTag { .. } | parso_xml::Event::EndTag { .. } => 1,
            _ => 1,
        };
    }
    n
}

fn count_events_quick(input: &str) -> usize {
    use quick_xml::events::Event as Q;
    let mut reader = quick_xml::Reader::from_str(input);
    reader.config_mut().trim_text(false);
    let mut n = 0usize;
    loop {
        match reader.read_event() {
            Ok(Q::Eof) | Err(_) => break,
            _ => n += 1,
        }
    }
    n
}

fn bench_xml(c: &mut Criterion) {
    let text = doc(6_000); // ~1.1 MB
    let xml = Xml::new().unwrap();
    // Sanity: both readers see the document.
    assert!(count_events_xml(&xml, &text) > 100_000);
    assert!(count_events_quick(&text) > 100_000);

    let mut group = c.benchmark_group("xml");
    group
        .throughput(Throughput::Bytes(text.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(30);

    group.bench_function("events", |b| {
        b.iter(|| count_events_xml(black_box(&xml), black_box(&text)))
    });
    group.bench_function("quick-xml/events", |b| {
        b.iter(|| count_events_quick(black_box(&text)))
    });
    group.bench_function("dom", |b| {
        b.iter(|| xml.dom(black_box(&text)).unwrap().root.name)
    });
    group.bench_function("lex", |b| {
        b.iter(|| xml.lex(black_box(&text)).unwrap().len())
    });
    group.bench_function("lex-emitted", |b| {
        b.iter(|| parso_xml::xmllex::lex(black_box(&text)).unwrap().len())
    });
    group.bench_function("structural", |b| {
        b.iter(|| parso_xml::xmllex::structural(black_box(&text)).unwrap().len())
    });
    group.bench_function("ast", |b| {
        b.iter(|| xml.parse_ast(black_box(&text)).is_ok())
    });
    group.throughput(Throughput::Elements(1));
    group.bench_function("construct", |b| b.iter(|| Xml::new().unwrap()));
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().with_profiler(Gperf);
    targets = bench_xml
}
criterion_main!(benches);
