//! The ceiling of the semantic batch on XML: the specialized event walk, the
//! semantic pull reader (a session stopping after `COMMIT_BUDGET` commits), and
//! the two batches over the session's own `Builder` — the LR walk's public
//! `parse_tokens` and the descent's hidden `__parso_parse_tokens_frames`, the
//! regions run with no pause. Each is timed with the whole input lexed in the
//! number, as the readers read; the batches also over tokens lexed once, and
//! the two walks' setup (their lexing) on its own. A `Semantics` that does
//! nothing shows what each walk costs with none of the builder's work in it.
//! Every path's events are held to the walk's before anything is timed.
//!
//! usage: `xmlbatch CORPORA_DIR [PASSES]`
//!
//! `LAB_INS=1` prints instructions a byte and cycles a byte in place of MB/s,
//! as `typed` does. `LAB_ONLY=doc/stage` narrows the run.
#![allow(dead_code, non_snake_case)]
use parso_core::span::Span;
use parso_plan_lab::median;
use parso_xml::Event;
use parso_xml::grammar::events::{batch_frames, batch_frames_tokens, batch_lr, batch_lr_tokens, batch_tokens};
use parso_xml::grammar::xml_grammar::semantics::{self, Semantics};
use std::borrow::Cow;
use std::hint::black_box;
use std::time::Instant;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The semantics that does nothing: the walks' cost with no builder's work.
struct Noop;
impl<'i> Semantics<'i> for Noop {
    type Error = parso_xml::Error;
    type Document = ();
    type Prolog = ();
    type Misc = ();
    type Mitem = ();
    type Doctype = ();
    type Docitems = ();
    type Docitem = ();
    type Subitems = ();
    type Subitem = ();
    type Element = ();
    type Child = ();
    type Tag = ();
    type Opened = ();
    type Close = ();
    type Start = ();
    type Empty = ();
    type End = ();
    type Attrs = ();
    type Attr = ();
    type Dup = &'i str;
    type Value = Cow<'i, str>;
    type Content = ();
    type After = ();
    type More = Vec<(&'i str, bool)>;
    type RunText = ();
    type RunEntity = ();
    type Markup = ();

    fn document_document(&mut self, _: Span, _: (), _: (), _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn prolog_none(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn prolog_doctyped(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn misc_nil(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn misc_cons(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn mitem_comment(&mut self, _: Span, _: &'i str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn mitem_pi(&mut self, _: Span, _: &'i str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn doctype_doctype(&mut self, _: Span, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn docitems_nil(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn docitems_cons(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn docitem_text(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn docitem_dq(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn docitem_sq(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn docitem_subset(&mut self, _: Span, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitems_nil(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitems_cons(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_text(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_gt(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_dq(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_sq(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_comment(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_pi(&mut self, _: Span, _: &str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_entity(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_element(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_attlist(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn subitem_notation(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn element_root(&mut self, _: Span, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn child_child(&mut self, _: Span, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn opened(&mut self, _: Span, _: &'i str, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn tag_tag(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn start(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn empty(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn end(&mut self, _: Span, _: (), _: (), _: &'i str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn close_pair(&mut self, _: Span, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn close_empty(&mut self, _: Span, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn attrs_nil(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn attrs_cons(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn dup(&mut self, _: Span, name: &'i str) -> Result<&'i str, parso_xml::Error> { Ok(name) }
    fn attr_attr(&mut self, _: Span, _: &'i str, _: Cow<'i, str>) -> Result<(), parso_xml::Error> { Ok(()) }
    fn value_dq(&mut self, _: Span, text: &'i str) -> Result<Cow<'i, str>, parso_xml::Error> { Ok(Cow::Borrowed(text)) }
    fn value_sq(&mut self, _: Span, text: &'i str) -> Result<Cow<'i, str>, parso_xml::Error> { Ok(Cow::Borrowed(text)) }
    fn content_nil(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn content_text(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn content_entity(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn content_markup(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn after_nil(&mut self, _: Span) -> Result<(), parso_xml::Error> { Ok(()) }
    fn after_markup(&mut self, _: Span, _: (), _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn more_nil(&mut self, _: Span) -> Result<Vec<(&'i str, bool)>, parso_xml::Error> { Ok(Vec::new()) }
    fn more_text(&mut self, _: Span, _: &'i str, more: Vec<(&'i str, bool)>) -> Result<Vec<(&'i str, bool)>, parso_xml::Error> { Ok(more) }
    fn more_entity(&mut self, _: Span, _: &'i str, more: Vec<(&'i str, bool)>) -> Result<Vec<(&'i str, bool)>, parso_xml::Error> { Ok(more) }
    fn run_text(&mut self, _: Span, _: &'i str, _: Vec<(&'i str, bool)>) -> Result<(), parso_xml::Error> { Ok(()) }
    fn run_entity(&mut self, _: Span, _: &'i str, _: Vec<(&'i str, bool)>) -> Result<(), parso_xml::Error> { Ok(()) }
    fn markup_elem(&mut self, _: Span, _: ()) -> Result<(), parso_xml::Error> { Ok(()) }
    fn markup_comment(&mut self, _: Span, _: &'i str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn markup_cdata(&mut self, _: Span, _: &'i str) -> Result<(), parso_xml::Error> { Ok(()) }
    fn markup_pi(&mut self, _: Span, _: &'i str) -> Result<(), parso_xml::Error> { Ok(()) }
}

/// Times `f`, as `typed` does: under `LAB_INS`, the least instructions a byte
/// over the passes, then the least cycles a byte over the passes a performance
/// core did all of, and how many those were; else MB/s by the median.
struct Bench { passes: usize, ins: bool }
impl Bench {
    fn row(&self, doc: &str, stage: &str, size: usize, mut f: impl FnMut()) {
        if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
            return;
        }
        if self.ins {
            let runs: Vec<[u64; 4]> = (0..self.passes)
                .map(|_| {
                    let before = parso_plan_lab::counters::retired();
                    f();
                    let after = parso_plan_lab::counters::retired();
                    std::array::from_fn(|i| after[i] - before[i])
                })
                .collect();
            let a_byte = |n: Option<u64>| n.map(|n| n as f64 / size as f64);
            let instructions = a_byte(runs.iter().map(|r| r[0]).min()).expect("a run");
            let on_p: Vec<&[u64; 4]> = runs.iter().filter(|r| r[2] as f64 >= 0.999 * r[0] as f64).collect();
            match a_byte(on_p.iter().map(|r| r[1]).min()) {
                Some(cycles) => println!("{doc:<24} {stage:<14} {instructions:8.2} {cycles:8.2} {:>3}/{}", on_p.len(), runs.len()),
                None => println!("{doc:<24} {stage:<14} {instructions:8.2} {:8.2}   E", a_byte(runs.iter().map(|r| r[1]).min()).expect("a run")),
            }
            return;
        }
        let t: Vec<f64> = (0..self.passes)
            .map(|_| {
                let t0 = Instant::now();
                f();
                t0.elapsed().as_secs_f64()
            })
            .collect();
        println!("{doc:<24} {stage:<14} {:8.0}", size as f64 / median(t) / 1e6);
    }
}

/// The walk's events into a `Vec`, as a reader collecting them would.
fn walked<'a>(xml: &parso_xml::Xml, text: &'a str) -> Vec<Event<'a>> {
    let mut out = Vec::new();
    let mut ev = xml.events(text);
    while let Some(e) = ev.next_event().unwrap() {
        out.push(e);
    }
    out
}

fn pulled(text: &str, budget: u32) -> Vec<Event<'_>> {
    let mut out = Vec::new();
    let mut ev = parso_xml::__private::semantic_events_budgeted(text, parso_xml::Limits::DEFAULT.depth_u32(), budget);
    while let Some(e) = ev.next_event().unwrap() {
        out.push(e);
    }
    out
}

fn rows(b: &Bench, name: &str, text: &str) {
    let xml = parso_xml::Xml::new();
    let depth = parso_xml::Limits::DEFAULT.depth_u32();
    let budget = parso_xml::__private::COMMIT_BUDGET;
    let events = walked(&xml, text);
    // Every path makes the walk's events before anything is timed.
    assert!(pulled(text, budget) == events, "{name}: the pull reader's events are not the walk's");
    assert!(pulled(text, u32::MAX) == events, "{name}: the pull reader's events at one step are not the walk's");
    for (which, made) in [("the LR batch", batch_lr(text, depth)), ("the descent's batch", batch_frames(text, depth))] {
        assert!(made.result.is_ok(), "{name}: {which} refuses it: {:?}", made.result.unwrap_err());
        assert!(made.events == events, "{name}: {which}'s events are not the walk's");
    }
    let (spans, kinds) = batch_tokens(text);
    assert!(batch_lr_tokens(text, &spans, &kinds, depth).events == events, "{name}: the LR batch over lexed tokens");
    assert!(batch_frames_tokens(text, &spans, &kinds, depth).events == events, "{name}: the descent's batch over lexed tokens");
    assert!(semantics::parse_tokens(text, &spans, &kinds, &mut Noop).is_ok(), "{name}: the LR walk refuses it with no semantics");
    assert!(semantics::__parso_parse_tokens_frames(text, &spans, &kinds, &mut Noop).is_ok(), "{name}: the descent refuses it with no semantics");
    let n = text.len();
    println!("# {name}: {n} bytes, {} tokens, {} events", kinds.len(), events.len());
    b.row(name, "scan", n, || { black_box(parso_xml::grammar::xmllex::structural_open(black_box(text)).unwrap().0.spans.len()); });
    b.row(name, "walk", n, || { black_box(walked(&xml, black_box(text))); });
    b.row(name, "walk-setup", n, || { black_box(xml.events(black_box(text))); });
    b.row(name, "pull", n, || { black_box(pulled(black_box(text), budget)); });
    b.row(name, "pull-setup", n, || { black_box(parso_xml::__private::semantic_events(black_box(text))); });
    b.row(name, "pull-1step", n, || { black_box(pulled(black_box(text), u32::MAX)); });
    b.row(name, "lr", n, || { black_box(batch_lr(black_box(text), depth)); });
    b.row(name, "frames", n, || { black_box(batch_frames(black_box(text), depth)); });
    b.row(name, "lr-tok", n, || { black_box(batch_lr_tokens(black_box(text), &spans, &kinds, depth)); });
    b.row(name, "frames-tok", n, || { black_box(batch_frames_tokens(black_box(text), &spans, &kinds, depth)); });
    b.row(name, "lr-noop", n, || { black_box(semantics::parse_tokens(black_box(text), &spans, &kinds, &mut Noop).unwrap()); });
    b.row(name, "frames-noop", n, || { black_box(semantics::__parso_parse_tokens_frames(black_box(text), &spans, &kinds, &mut Noop).unwrap()); });
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("corpora directory"));
    let passes: usize = args.next().map_or(9, |v| v.parse().unwrap());
    let names: Vec<String> = match std::env::var("LAB_DOCS") {
        Ok(list) => list.split(',').map(str::to_string).collect(),
        Err(_) => ["sample_rss.xml", "rpm_primary.xml", "rpm_other.xml", "large.plist", "huge.xml", "medium.svg", "gigantic.svg", "libreoffice_document.fodt"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    };
    parso_plan_lab::counters::prefer_p_core();
    let ins = std::env::var_os("LAB_INS").is_some();
    let b = Bench { passes, ins };
    println!("{:<24} {:<14} {:>8}", "document", "stage", if ins { "in/B     cy/B  on P" } else { "MB/s" });
    for name in names {
        let text = std::fs::read_to_string(dir.join("xml").join(&name)).unwrap_or_else(|e| panic!("{name}: {e}; run fetch-corpora.sh"));
        rows(&b, &name, &text);
    }
}
