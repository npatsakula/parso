//! XML benchmarks: the event walk (flagship), DOM, the grammar path,
//! bare scanning, and handle construction — against quick-xml's event
//! reader as the oracle over the same document.
//!
//! Run with `cargo bench -p parso-xml --bench xml`.

use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;


use criterion::black_box;
use criterion::criterion_group;
use criterion::criterion_main;
use criterion::Criterion;
use criterion::Throughput;
use parso_xml::Xml;

#[path = "../../../../benches/support/gperf.rs"]
mod gperf;

/// A mixed-content catalog: elements with attributes, text runs with
/// entities, CDATA, comments, PIs — ~1 MB, deterministic.
/// Nested elements with random names, attributes and text, so the
/// branches can't be learned the way `doc`'s fixed rhythm can.
fn random_xml(bytes: usize, seed: u64) -> String {
    fn below(s: &mut u64, n: u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s % n
    }
    fn word(s: &mut u64, out: &mut String) {
        out.push('n');
        for _ in 0..below(s, 8) {
            out.push(char::from(b'a' + below(s, 26) as u8));
        }
    }
    let mut r = seed;
    let mut out = String::from("<root>");
    let mut open: Vec<String> = Vec::new();
    while out.len() < bytes {
        match below(&mut r, 5) {
            0 | 1 if open.len() < 32 => {
                let mut name = String::new();
                word(&mut r, &mut name);
                out.push('<');
                out.push_str(&name);
                for a in 0..below(&mut r, 3) {
                    out.push_str(&format!(" a{a}=\""));
                    word(&mut r, &mut out);
                    out.push('"');
                }
                out.push('>');
                open.push(name);
            }
            2 => {
                if let Some(name) = open.pop() {
                    out.push_str("</");
                    out.push_str(&name);
                    out.push('>');
                }
            }
            _ => {
                word(&mut r, &mut out);
                out.push(' ');
            }
        }
    }
    while let Some(name) = open.pop() {
        out.push_str("</");
        out.push_str(&name);
        out.push('>');
    }
    out.push_str("</root>");
    out
}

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

/// The same count through the grammar's semantics, the pull reader the
/// batch prototype became: one `next_event` a committed event, a step of
/// the walk stopping after its budget of them.
fn count_events_pull(input: &str) -> usize {
    count_events_budgeted(input, parso_xml::__private::COMMIT_BUDGET)
}

/// [`count_events_pull`] with a step stopping after `budget` commits: the
/// budgets beside each other, to choose the default from.
fn count_events_budgeted(input: &str, budget: u32) -> usize {
    let mut events = parso_xml::__private::semantic_events_budgeted(input, parso_xml::Limits::DEFAULT.depth_u32(), budget);
    let mut n = 0usize;
    while events.next_event().unwrap().is_some() {
        n += 1;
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
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let text = doc(6_000); // ~1.1 MB
    let xml = Xml::new();
    // Sanity: both readers see the document.
    assert!(count_events_xml(&xml, &text) > 100_000);
    assert!(count_events_quick(&text) > 100_000);

    let mut group = c.benchmark_group("xml");
    group
        .throughput(Throughput::Bytes(text.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(30);

    group.bench_function("typed", |b| {
        use parso_xml::{Cdata, ReadXml, Typed};
        #[derive(ReadXml)]
        #[allow(dead_code)]
        struct BenchBook {
            #[xml(attr)]
            id: u64,
            title: String,
            author: String,
            pages: u64,
            note: Cdata,
            #[parso(name = "abstract")]
            abstract_text: String,
        }
        #[derive(ReadXml)]
        #[allow(dead_code)]
        struct BenchLibrary {
            book: Vec<BenchBook>,
        }
        b.iter(|| {
            let mut cur =
                Typed::new(black_box(xml.events(black_box(&text))));
            cur.element::<BenchLibrary>("library")
                .unwrap()
                .book
                .len()
        })
    });
    group.bench_function("events", |b| {
        b.iter(|| count_events_xml(black_box(&xml), black_box(&text)))
    });
    group.bench_function("quick-xml/events", |b| {
        b.iter(|| count_events_quick(black_box(&text)))
    });
    group.bench_function("dom", |b| {
        b.iter(|| xml.dom(black_box(&text)).unwrap().root.name)
    });
    // `lex` is the emitted scanner; that it agrees with the runtime
    // engine is the tests' job.
    // The token-tier pull: the byte engine, one step per token. The batch's number is
    // `structural` itself.
    group.bench_function("scan-tokens", |b| {
        b.iter(|| {
            let engine = &parso_xml::grammar::xmllex::IR;
            parso_core::read::Batch::lexed_by(black_box(&text), engine).upcoming().count()
        })
    });
    group.bench_function("structural", |b| {
        b.iter(|| {
            parso_xml::grammar::xmllex::structural(black_box(&text))
                .unwrap()
                .spans
                .len()
        })
    });
    let grammar_ref = parso_xml::grammar::xml_grammar::grammar();
    let lr_ref =
        parso_core::lr::Lr::try_compile(&grammar_ref.checked(&parso_xml::grammar::xml_grammar::START).unwrap()).unwrap();
    let convert_ref = |t: &parso_xml::grammar::XmlTok<'_>| -> &'static str {
        use parso_xml::grammar::XmlTok as T;
        match t {
            T::Name(_) => "Name",
            T::EndName(_) => "EndName",
            T::Text(_) => "Text",
            T::Entity(_) => "Entity",
            T::AttrDq(_) => "AttrDq",
            T::AttrSq(_) => "AttrSq",
            T::Comment(_) => "Comment",
            T::TopComment(_) => "TopComment",
            T::Cdata(_) => "Cdata",
            T::PI(_) => "PI",
            T::TopPI(_) => "TopPI",
            T::Doctype(name, _) => name,
        }
    };
    // The reference tier beside `parse_ast`'s direct-coded one, on this
    // document and on an unpredictable one.
    let reference = |doc: &str| {
        let spans = parso_xml::grammar::lex(doc).unwrap();
        let tokens = by_grammar.map_tokens(doc, &spans).unwrap();
        lr_ref.parse(&convert_ref, black_box(&tokens)).is_ok()
    };
    group.bench_function("ast-lr", |b| b.iter(|| reference(black_box(&text))));
    let random = random_xml(text.len(), 0x9E37_79B9_7F4A_7C15);
    assert!(by_grammar.parse_ast(&random).is_ok());
    group.throughput(Throughput::Bytes(random.len() as u64));
    group.bench_function("random/ast", |b| {
        b.iter(|| by_grammar.parse_ast(black_box(&random)).is_ok())
    });
    group.bench_function("random/ast-lr", |b| {
        b.iter(|| reference(black_box(&random)))
    });
    group.throughput(Throughput::Bytes(text.len() as u64));
    group.bench_function("ast", |b| {
        b.iter(|| by_grammar.parse_ast(black_box(&text)).is_ok())
    });
    group.throughput(Throughput::Elements(1));
    group.bench_function("construct", |b| b.iter(|| parso_xml::grammar::XmlGrammar::new().unwrap()));
    group.finish();
}

/// The specialized walk against the semantic pull reader over the real
/// documents (the plan-lab corpora, where they are checked out): the same
/// events, counted, MB/s each. The reader is held to the walk by the tests;
/// whether it is the public walk is a question of what this says.
fn bench_pull(c: &mut Criterion) {
    let xml = Xml::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tools/plan-lab/corpora/xml");
    let mut group = c.benchmark_group("events/pull");
    for name in ["sample_rss.xml", "rpm_primary.xml", "large.plist", "huge.xml", "gigantic.svg"] {
        let Ok(text) = std::fs::read_to_string(format!("{dir}/{name}")) else { continue };
        let walked = count_events_xml(&xml, &text);
        assert_eq!(count_events_pull(&text), walked, "{name}");
        group.throughput(Throughput::Bytes(text.len() as u64));
        group.bench_function(format!("walk/{name}"), |b| b.iter(|| count_events_xml(&xml, black_box(&text))));
        group.bench_function(format!("pull/{name}"), |b| b.iter(|| count_events_pull(black_box(&text))));
        // The candidate budgets, where they are asked for by name: the
        // default is chosen from them, and re-measured the same way.
        if std::env::var_os("PARSO_BUDGETS").is_some() {
            for budget in [1u32, 2, 4, 8, 16, 32] {
                group.bench_function(format!("budget{budget}/{name}"), |b| b.iter(|| count_events_budgeted(black_box(&text), budget)));
            }
        }
    }
    group.finish();
}

criterion_group! {
    name = benches;
    config = gperf::config();
    targets = bench_xml, bench_pull
}
criterion_main!(benches);
