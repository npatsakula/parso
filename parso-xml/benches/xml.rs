//! XML benchmarks: the event walk (flagship), DOM, the grammar path,
//! bare lexing, and handle construction — against quick-xml's event
//! reader as the oracle over the same document.
//!
//! Run with `cargo bench -p parso-xml --bench xml`.

use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

// The calibration oracle (RS rung of the middle-end redesign): the
// same 13 token languages hand-translated to regex-automata patterns,
// longest-first so leftmost-first preference reproduces maximal munch
// (construction check 2 makes the tokens disjoint, so a static
// longest-first order is exactly our longest-match rule). Byte
// classes are `(?-u)` — the automaton runs over raw bytes, mirroring
// `xmllex`. Bench-only dev-dep; nothing ships.
mod oracle {
    use regex_automata::Anchored;
    use regex_automata::Input;

    const ENTITY: &str =
        "&(?:#[0-9]+|#x[0-9a-fA-F]+|lt|gt|amp|quot|apos);";

    pub fn patterns() -> Vec<&'static str> {
        vec![
            // Comment
            r"(?-u:<!--(?:[^-]|-[^-])*-?-->)",
            // Cdata
            r"(?-u:<!\[CDATA\[(?:[^\]]|\][^\]]|\]\]*[^\]>])*\]?\]*\]\]>)",
            // PI
            r"(?-u:<\?(?:[^?]|\?+[^?\?>])*\?*\?>)",
            // Entity
            ENTITY,
            // AttrDq, AttrSq (entities folded)
            r#"(?-u:"(?:[^"<>&]|&(?:#[0-9]+|#x[0-9a-fA-F]+|lt|gt|amp|quot|apos);)*")"#,
            r"(?-u:'(?:[^'<>&]|&(?:#[0-9]+|#x[0-9a-fA-F]+|lt|gt|amp|quot|apos);)*')",
            // Word — the negated class, high bytes admitted
            "(?-u:[^<>&/='\"\\t\\r\\n ]+)",
            // Literals, longest first: `</`, `/>`, then singles
            "</",
            "/>",
            "=",
            ">",
            "<",
            "/",
        ]
    }

    /// ws skip + a per-position search callback returning the next
    /// token's span — the same loop shape as `xmllex::lex`. Returns
    /// None where our lexer would error.
    fn scan(
        bytes: &[u8],
        mut search: impl FnMut(&[u8], usize) -> Option<(usize, usize)>,
    ) -> Option<Vec<(usize, usize)>> {
        let mut out = Vec::with_capacity(bytes.len() / 4 + 1);
        let mut i = 0usize;
        while i < bytes.len() {
            if matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
                i += 1;
                continue;
            }
            let (start, end) = search(bytes, i)?;
            debug_assert!(end > start, "empty match at {start}");
            out.push((start, end));
            i = end;
        }
        Some(out)
    }

    fn is_ws(b: u8) -> bool {
        matches!(b, b' ' | b'\t' | b'\n' | b'\r')
    }

    pub fn lex_dense(
        re: &regex_automata::dfa::regex::Regex,
        bytes: &[u8],
    ) -> Option<Vec<(usize, usize)>> {
        scan(bytes, |bytes, i| {
            let mut input = Input::new(bytes).anchored(Anchored::Yes);
            input.set_start(i);
            re.try_search(&input)
                .ok()
                .flatten()
                .map(|m| (i, m.end()))
        })
    }

    /// The most favorable generic-engine configuration: unanchored
    /// search from the current position — the leftmost match IS the
    /// next token (sequential scanning only stops at token
    /// boundaries), and unanchored searches are where regex-automata's
    /// prefilter layer (memchr, Teddy) can engage. Skipped bytes must
    /// be whitespace, else our lexer would have errored there.
    pub fn lex_next_dense(
        re: &regex_automata::dfa::regex::Regex,
        bytes: &[u8],
    ) -> Option<Vec<(usize, usize)>> {
        scan(bytes, |bytes, i| {
            let mut input = Input::new(bytes);
            input.set_start(i);
            let m = re.try_search(&input).ok().flatten()?;
            if !bytes[i..m.start()].iter().copied().all(is_ws) {
                return None;
            }
            Some((m.start(), m.end()))
        })
    }

    pub fn lex_lazy(
        re: &regex_automata::hybrid::regex::Regex,
        bytes: &[u8],
    ) -> Option<Vec<(usize, usize)>> {
        let mut cache = re.create_cache();
        scan(bytes, |bytes, i| {
            let mut input = Input::new(bytes).anchored(Anchored::Yes);
            input.set_start(i);
            re.try_search(&mut cache, &input)
                .ok()
                .flatten()
                .map(|m| (i, m.end()))
        })
    }

    pub fn build_dense() -> regex_automata::dfa::regex::Regex {
        regex_automata::dfa::regex::Builder::new()
            .syntax(syntax())
            .build_many(&patterns())
            .expect("dense oracle builds")
    }

    pub fn build_lazy() -> regex_automata::hybrid::regex::Regex {
        regex_automata::hybrid::regex::Builder::new()
            .syntax(syntax())
            .build_many(&patterns())
            .expect("lazy oracle builds")
    }

    fn syntax() -> regex_automata::util::syntax::Config {
        // The negated classes must admit raw high bytes (Word runs
        // through UTF-8 continuation bytes); the haystack itself is
        // `&str`-backed, so the pattern-level UTF-8 restriction is
        // the only thing to lift.
        regex_automata::util::syntax::Config::new().utf8(false)
    }
}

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

    // The oracle must agree with the emitted scanner span-for-span on
    // the bench document before its number means anything as a bar.
    {
        let spans = |v: Vec<(usize, usize)>| v;
        let mine: Vec<(usize, usize)> = parso_xml::xmllex::lex(&text)
            .unwrap()
            .spans
            .iter()
            .map(|&(s, e)| (s as usize, e as usize))
            .collect();
        let dense = oracle::build_dense();
        let lazy = oracle::build_lazy();
        assert_eq!(
            spans(oracle::lex_dense(&dense, text.as_bytes())
                .expect("dense oracle lexes the bench doc")),
            mine,
            "dense oracle spans must equal the emitted scanner's"
        );
        assert_eq!(
            spans(oracle::lex_lazy(&lazy, text.as_bytes())
                .expect("lazy oracle lexes the bench doc")),
            mine,
            "lazy oracle spans must equal the emitted scanner's"
        );
        assert_eq!(
            spans(oracle::lex_next_dense(&dense, text.as_bytes())
                .expect("unanchored oracle lexes the bench doc")),
            mine,
            "unanchored oracle spans must equal the emitted scanner's"
        );
    }
    let dense = oracle::build_dense();
    let lazy = oracle::build_lazy();

    group.bench_function("regex-automata/dense", |b| {
        b.iter(|| {
            oracle::lex_dense(
                black_box(&dense),
                black_box(text.as_bytes()),
            )
            .unwrap()
            .len()
        })
    });
    group.bench_function("regex-automata/next", |b| {
        b.iter(|| {
            oracle::lex_next_dense(
                black_box(&dense),
                black_box(text.as_bytes()),
            )
            .unwrap()
            .len()
        })
    });
    group.bench_function("regex-automata/lazy", |b| {
        b.iter(|| {
            oracle::lex_lazy(
                black_box(&lazy),
                black_box(text.as_bytes()),
            )
            .unwrap()
            .len()
        })
    });
    group.bench_function("typed", |b| {
        use parso_xml::{Cdata, EventSource, ReadXml, Typed};
        #[derive(ReadXml)]
        #[allow(dead_code)]
        struct BenchBook {
            #[attr]
            id: u64,
            title: String,
            author: String,
            pages: u64,
            note: Cdata,
            #[tag = "abstract"]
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
    // `lex` now rides the emitted scanner (the handle dropped its
    // runtime engine — the retired `lex-emitted` twin WAS the
    // comparison; the emitted≡runtime equality is the test
    // differential's job, self-constructed there).
    group.bench_function("lex", |b| {
        b.iter(|| xml.lex(black_box(&text)).unwrap().len())
    });
    // The token-tier pulls (rung 3/4): the compiled scan core, one
    // scan_one per token, and the degenerate mask tier over it (no
    // licensed pairs — the pure-structural marks only). The batch's
    // number is `lex-emitted` itself.
    group.bench_function("scan-tokens", |b| {
        use parso_core::source::ScanSource;
        b.iter(|| {
            let mut s = ScanSource::<parso_xml::xmllex::XmlLex>::new(
                black_box(&text),
            );
            let mut n = 0usize;
            while !s.next_tok().is_end() {
                n += 1;
            }
            n
        })
    });
    #[cfg(feature = "simd")]
    group.bench_function("mask-tokens", |b| {
        b.iter(|| {
            parso_xml::MaskSource::new(black_box(&text))
                .unwrap()
                .count()
        })
    });
    group.bench_function("structural", |b| {
        b.iter(|| {
            parso_xml::xmllex::structural(black_box(&text))
                .unwrap()
                .spans
                .len()
        })
    });
    let grammar_ref = parso_xml::grammar();
    let lr_ref =
        parso_core::lr::Lr::try_compile(&grammar_ref, &parso_xml::xml_grammar::START).unwrap();
    let convert_ref = |t: &parso_xml::XmlTok<'_>| -> &'static str {
        use parso_xml::XmlTok as T;
        match t {
            T::Word(_) => "Word",
            T::Entity(_) => "Entity",
            T::AttrDq(_) => "AttrDq",
            T::AttrSq(_) => "AttrSq",
            T::Comment(_) => "Comment",
            T::Cdata(_) => "Cdata",
            T::PI(_) => "PI",
        }
    };
    // The reference tier beside `parse_ast`'s direct-coded one, on this
    // document and on an unpredictable one.
    let reference = |doc: &str| {
        let spans = xml.lex(doc).unwrap();
        let tokens = xml.map_tokens(doc, &spans).unwrap();
        lr_ref.parse(&convert_ref, black_box(&tokens)).is_ok()
    };
    group.bench_function("ast-lr", |b| b.iter(|| reference(black_box(&text))));
    let random = random_xml(text.len(), 0x9E37_79B9_7F4A_7C15);
    assert!(xml.parse_ast(&random).is_ok());
    group.throughput(Throughput::Bytes(random.len() as u64));
    group.bench_function("random/ast", |b| {
        b.iter(|| xml.parse_ast(black_box(&random)).is_ok())
    });
    group.bench_function("random/ast-lr", |b| {
        b.iter(|| reference(black_box(&random)))
    });
    group.throughput(Throughput::Bytes(text.len() as u64));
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
