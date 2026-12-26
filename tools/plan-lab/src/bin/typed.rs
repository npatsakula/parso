//! Typed reads on real documents, split into stages, beside the same structs
//! through serde. MB/s always; PMU counters too when run with sudo.
//!
//! The stages nest: `scan` finds tokens, `walk` adds the cursor and skips every
//! value, `typed` adds building them. So `walk - scan` is the cursor and
//! `typed - walk` is values. XML's grammar rows are cumulative too: spans add
//! the `Spanned` conversion, `map-tokens` the payload facade, `grammar-walk`
//! the LR driver, and `grammar` the semantic checks. The structs read part of
//! each document, as an application would, and every pair of readers is checked
//! to agree first.
//! They leave out fields that can be null, which `Option` fields reject by design.
//!
//! usage: `typed CORPORA_DIR [PASSES]`
//!
//! `LAB_INS=1` prints instructions a byte and cycles a byte in place of MB/s, for a
//! machine that has other work on it: see `Bench::row`.
#![allow(dead_code, non_snake_case)]
use parso_plan_lab::docs::*;
use parso_plan_lab::{median, same_debug};
use parso_xml::{ReadXml, Typed};
use serde::Deserialize;
use std::hint::black_box;
use std::time::Instant;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;


/// A child read and thrown away. `ReadXml` takes children in document order, so a child
/// nobody wants still needs a field.
#[derive(Debug, PartialEq)]
struct XmlSkip;
impl ReadXml for XmlSkip {
    type State = ();
    fn head(_: &parso_xml::ElementHead<'_>) -> Result<(), parso_xml::Error> {
        Ok(())
    }
    fn body<S: parso_xml::EventSource>(cur: &mut Typed<S>, _: (), closed: bool) -> Result<XmlSkip, parso_xml::Error> {
        if !closed {
            cur.skip()?;
        }
        Ok(XmlSkip)
    }
}
impl<'de> Deserialize<'de> for XmlSkip {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<XmlSkip, D::Error> {
        serde::de::IgnoredAny::deserialize(d).map(|_| XmlSkip)
    }
}

#[derive(ReadXml, Deserialize, Debug, PartialEq)]
#[serde(rename = "metadata")]
struct RpmMetadata { package: Vec<RpmPackage> }
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RpmPackage {
    name: String, arch: String, version: RpmVersion, checksum: XmlSkip, summary: String,
    description: String, packager: String, url: String, time: XmlSkip, size: XmlSkip,
    location: XmlSkip, format: XmlSkip,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RpmVersion {
    #[xml(attr)] #[serde(rename = "@epoch")] epoch: u64,
    #[xml(attr)] #[serde(rename = "@ver")] ver: String,
    #[xml(attr)] #[serde(rename = "@rel")] rel: String,
}

#[derive(ReadXml, Deserialize, Debug, PartialEq)]
#[serde(rename = "otherdata")]
struct RpmOther { package: Vec<RpmOtherPackage> }
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RpmOtherPackage {
    #[xml(attr)] #[serde(rename = "@pkgid")] pkgid: String,
    #[xml(attr)] #[serde(rename = "@name")] name: String,
    #[xml(attr)] #[serde(rename = "@arch")] arch: String,
    version: RpmVersion,
    changelog: Vec<RpmChange>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RpmChange {
    #[xml(attr)] #[serde(rename = "@author")] author: String,
    #[xml(attr)] #[serde(rename = "@date")] date: u64,
    #[xml(text)] #[serde(rename = "$text")] text: String,
}

// A feed: children in whatever order the generator wrote them, some of them missing
// from some items, most of them not asked for, text in CDATA. quick-xml matches a field
// by an element's local name, so nothing here names a child whose local name two
// elements share (`link` and `atom10:link`, `description` and `media:description`, `author` and
// `itunes:author`).
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
#[serde(rename = "rss")]
struct Rss {
    #[xml(attr)] #[serde(rename = "@version")] version: String,
    channel: RssChannel,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RssChannel {
    title: String,
    language: String,
    generator: Option<String>,
    #[parso(name = "pubDate")] #[serde(rename = "pubDate")] pub_date: String,
    #[parso(name = "lastBuildDate")] #[serde(rename = "lastBuildDate")] last_build: Option<String>,
    #[parso(name = "managingEditor")] #[serde(rename = "managingEditor")] editor: Option<String>,
    item: Vec<RssItem>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RssItem {
    title: String,
    link: String,
    description: Option<String>,
    #[parso(name = "pubDate")] #[serde(rename = "pubDate")] pub_date: String,
    enclosure: RssEnclosure,
    guid: RssGuid,
    #[parso(name = "itunes:duration")] #[serde(rename = "duration")] duration: Option<String>,
    #[parso(name = "itunes:summary")] #[serde(rename = "summary")] summary: Option<String>,
    #[parso(name = "dc:creator")] #[serde(rename = "creator")] creator: Option<String>,
    #[parso(name = "media:thumbnail")] #[serde(rename = "thumbnail")] thumbnail: RssThumbnail,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RssEnclosure {
    #[xml(attr)] #[serde(rename = "@url")] url: String,
    #[xml(attr)] #[serde(rename = "@length")] length: u64,
    #[xml(attr)] #[parso(name = "type")] #[serde(rename = "@type")] kind: String,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RssGuid {
    #[xml(attr)] #[parso(name = "isPermaLink")] #[serde(rename = "@isPermaLink")] permalink: Option<bool>,
    #[xml(text)] #[serde(rename = "$text")] id: String,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RssThumbnail { #[xml(attr)] #[serde(rename = "@url")] url: String }

// A property list: every value is one of seven elements, and a dict is keys and values
// in turn, so the children are an enum and the order is the data.
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
#[serde(rename = "plist")]
struct Plist {
    #[xml(attr)] #[serde(rename = "@version")] version: String,
    dict: PlistItems,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct PlistItems { #[serde(rename = "$value", default)] items: Vec<PlistValue> }
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
enum PlistValue {
    Key(String),
    String(String),
    Integer(i64),
    Array(PlistItems),
    Dict(PlistItems),
    True,
    False,
}

// A drawing: six kinds of element under the root and four under a group, each kind
// repeated with the others between, and most attributes on only some of them.
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
#[serde(rename = "svg")]
struct Svg {
    #[xml(attr)] #[serde(rename = "@width")] width: f64,
    #[xml(attr)] #[serde(rename = "@height")] height: f64,
    #[parso(name = "linearGradient")] #[serde(rename = "linearGradient", default)] linear: Vec<SvgLinear>,
    #[parso(name = "radialGradient")] #[serde(rename = "radialGradient", default)] radial: Vec<SvgRadial>,
    #[parso(name = "clipPath")] #[serde(rename = "clipPath", default)] clip: Vec<SvgClip>,
    #[serde(default)] filter: Vec<SvgFilter>,
    #[serde(default)] path: Vec<SvgPath>,
    #[serde(default)] g: Vec<SvgGroup>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgStop {
    #[xml(attr)] #[serde(rename = "@offset")] offset: f64,
    #[xml(attr)] #[parso(name = "stop-color")] #[serde(rename = "@stop-color")] color: Option<String>,
    #[xml(attr)] #[parso(name = "stop-opacity")] #[serde(rename = "@stop-opacity")] opacity: Option<f64>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgLinear {
    #[xml(attr)] #[serde(rename = "@id")] id: String,
    #[xml(attr)] #[serde(rename = "@x1")] x1: Option<f64>,
    #[xml(attr)] #[serde(rename = "@x2")] x2: Option<f64>,
    #[xml(attr)] #[serde(rename = "@y1")] y1: Option<f64>,
    #[xml(attr)] #[serde(rename = "@y2")] y2: Option<f64>,
    #[xml(attr)] #[parso(name = "xlink:href")] #[serde(rename = "@href")] href: Option<String>,
    #[serde(default)] stop: Vec<SvgStop>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgRadial {
    #[xml(attr)] #[serde(rename = "@id")] id: String,
    #[xml(attr)] #[serde(rename = "@cx")] cx: f64,
    #[xml(attr)] #[serde(rename = "@cy")] cy: f64,
    #[xml(attr)] #[serde(rename = "@r")] r: f64,
    #[xml(attr)] #[serde(rename = "@fx")] fx: Option<f64>,
    #[xml(attr)] #[serde(rename = "@fy")] fy: Option<f64>,
    #[xml(attr)] #[parso(name = "gradientTransform")] #[serde(rename = "@gradientTransform")] transform: Option<String>,
    #[xml(attr)] #[parso(name = "xlink:href")] #[serde(rename = "@href")] href: Option<String>,
    #[serde(default)] stop: Vec<SvgStop>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgClip {
    #[xml(attr)] #[serde(rename = "@id")] id: String,
    #[serde(default)] ellipse: Vec<SvgEllipse>,
    #[serde(default)] path: Vec<SvgPath>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgEllipse {
    #[xml(attr)] #[serde(rename = "@cx")] cx: f64,
    #[xml(attr)] #[serde(rename = "@cy")] cy: f64,
    #[xml(attr)] #[serde(rename = "@rx")] rx: f64,
    #[xml(attr)] #[serde(rename = "@ry")] ry: f64,
    #[xml(attr)] #[serde(rename = "@transform")] transform: Option<String>,
    #[xml(attr)] #[serde(rename = "@fill")] fill: Option<String>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgPath {
    #[xml(attr)] #[serde(rename = "@d")] d: String,
    #[xml(attr)] #[serde(rename = "@fill")] fill: Option<String>,
    #[xml(attr)] #[serde(rename = "@stroke")] stroke: Option<String>,
    #[xml(attr)] #[parso(name = "stroke-width")] #[serde(rename = "@stroke-width")] stroke_width: Option<f64>,
    #[xml(attr)] #[parso(name = "fill-opacity")] #[serde(rename = "@fill-opacity")] fill_opacity: Option<f64>,
    #[xml(attr)] #[serde(rename = "@transform")] transform: Option<String>,
    #[xml(attr)] #[serde(rename = "@filter")] filter: Option<String>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgFilter {
    #[xml(attr)] #[serde(rename = "@id")] id: String,
    #[xml(attr)] #[serde(rename = "@x")] x: Option<f64>,
    #[xml(attr)] #[serde(rename = "@y")] y: Option<f64>,
    #[xml(attr)] #[serde(rename = "@width")] width: Option<f64>,
    #[xml(attr)] #[serde(rename = "@height")] height: Option<f64>,
    #[parso(name = "feGaussianBlur")] #[serde(rename = "feGaussianBlur", default)] blur: Vec<SvgBlur>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgBlur { #[xml(attr)] #[parso(name = "stdDeviation")] #[serde(rename = "@stdDeviation")] deviation: String }
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgGroup {
    #[xml(attr)] #[serde(rename = "@transform")] transform: Option<String>,
    #[xml(attr)] #[parso(name = "clip-path")] #[serde(rename = "@clip-path")] clip_path: Option<String>,
    #[xml(attr)] #[serde(rename = "@opacity")] opacity: Option<f64>,
    #[serde(default)] path: Vec<SvgPath>,
    #[serde(default)] circle: Vec<SvgCircle>,
    #[serde(default)] g: Vec<SvgGroup>,
    #[serde(default)] ellipse: Vec<SvgEllipse>,
}
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct SvgCircle {
    #[xml(attr)] #[serde(rename = "@cx")] cx: f64,
    #[xml(attr)] #[serde(rename = "@cy")] cy: f64,
    #[xml(attr)] #[serde(rename = "@r")] r: f64,
    #[xml(attr)] #[parso(name = "fill-opacity")] #[serde(rename = "@fill-opacity")] fill_opacity: Option<f64>,
    #[xml(attr)] #[serde(rename = "@fill")] fill: Option<String>,
}

/// Times `f`, and counts it when `k` is there.
struct Bench<'a> { k: &'a Option<parso_plan_lab::counters::Kpc>, passes: usize, ins: bool }
impl Bench<'_> {
    fn row(&self, doc: &str, stage: &str, size: usize, tokens: usize, mut f: impl FnMut()) {
        // LAB_ONLY=doc/stage narrows the run, to hold one stage under a profiler.
        if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
            return;
        }
        // LAB_INS: instructions a byte in place of MB/s, the least of `passes`
        // runs, then cycles a byte, the least of the runs a performance core did
        // all of, then how many of the runs those were. Lower is better. A machine
        // with other work on it gives the same instructions, and the same cycles
        // for as long as some run gets a performance core to itself; where none
        // did, the cycles are an efficiency core's and are marked `E`.
        if self.ins {
            let runs: Vec<[u64; 4]> = (0..self.passes).map(|_| {
                let before = parso_plan_lab::counters::retired();
                f();
                let after = parso_plan_lab::counters::retired();
                std::array::from_fn(|i| after[i] - before[i])
            }).collect();
            let a_byte = |n: Option<u64>| n.map(|n| n as f64 / size as f64);
            let instructions = a_byte(runs.iter().map(|r| r[0]).min()).expect("a run");
            let on_p: Vec<&[u64; 4]> = runs.iter().filter(|r| r[2] as f64 >= 0.999 * r[0] as f64).collect();
            match a_byte(on_p.iter().map(|r| r[1]).min()) {
                Some(cycles) => println!("{doc:<24} {stage:<14} {instructions:8.2} {cycles:8.2} {:>3}/{}", on_p.len(), runs.len()),
                None => println!("{doc:<24} {stage:<14} {instructions:8.2} {:8.2}   E", a_byte(runs.iter().map(|r| r[1]).min()).expect("a run")),
            }
            return;
        }
        let t: Vec<f64> = (0..self.passes).map(|_| {
            let t0 = Instant::now();
            f();
            t0.elapsed().as_secs_f64()
        }).collect();
        let mbs = size as f64 / median(t) / 1e6;
        print!("{doc:<24} {stage:<14} {mbs:8.0}");
        if let Some(k) = self.k {
            use parso_plan_lab::counters::*;
            let mut runs: Vec<[u64; 8]> = (0..21).map(|_| {
                let a = k.get();
                f();
                delta(a, k.get())
            }).collect();
            runs.sort_by_key(|e| e[CY]);
            let e = runs[runs.len() / 2];
            let p = |i: usize| e[i] as f64 / tokens as f64;
            print!(" {:8.1} {:8.1} {:5.2} {:7.3}", p(CY), p(IN), p(IN) / p(CY), p(CM) + p(IM));
        }
        println!();
    }
}

fn json_rows<T>(b: &Bench, name: &str, text: &str)
where
    T: for<'i> parso_json::Read<'i, parso_json::Json> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let tokens = parso_json::grammar::json::token::structural(text).unwrap().spans.len();
    let n = text.len();
    b.row(name, "scan", n, tokens, || { black_box(parso_json::grammar::json::token::structural(black_box(text)).unwrap()); });
    b.row(name, "walk", n, tokens, || { black_box(parso_json::read::<Skipped>(black_box(text)).unwrap()); });
    b.row(name, "typed", n, tokens, || { black_box(parso_json::read::<T>(black_box(text)).unwrap()); });
    b.row(name, "serde-skip", n, tokens, || { black_box(serde_json::from_str::<serde::de::IgnoredAny>(black_box(text)).unwrap()); });
    b.row(name, "serde-typed", n, tokens, || { black_box(serde_json::from_str::<T>(black_box(text)).unwrap()); });
    // Writing, by the bytes written: the DOM through `WriteJson`, and serde_json's
    // own tree through parso's serializer and through serde_json's.
    let dom = parso_json::read::<parso_json::Value>(text).unwrap();
    let written = parso_json::write(&dom).unwrap();
    assert!(parso_json::read::<parso_json::Value>(&written).unwrap() == dom, "{name}: the DOM doesn't write back");
    b.row(name, "write-dom", written.len(), tokens, || { black_box(parso_json::write(black_box(&dom)).unwrap()); });
    let tree: serde_json::Value = serde_json::from_str(text).unwrap();
    let json = parso_json::Json;
    let ser = json.to_string(&tree).unwrap();
    // Only that it is JSON: serde_json reads a float back a unit off without
    // `float_roundtrip` and spells some floats otherwise, so neither its tree nor its
    // bytes are something to hold `ser` to here; the suite holds the serializer.
    assert!(parso_json::read::<parso_json::Value>(&ser).is_ok(), "{name}: the serializer doesn't write JSON");
    b.row(name, "write-ser", ser.len(), tokens, || { black_box(json.to_string(black_box(&tree)).unwrap()); });
    b.row(name, "serde-write", ser.len(), tokens, || { black_box(serde_json::to_string(black_box(&tree)).unwrap()); });
}

/// What `ciborium` reads from a whole document.
fn cib<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> T {
    ciborium::from_reader(bytes).expect("ciborium reads")
}

/// Whether `ciborium` reads `T` at all: it takes no integer for a float, and a JSON
/// document's whole numbers are integers here.
fn cib_reads<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> bool {
    ciborium::from_reader::<T, _>(bytes).is_ok()
}

fn cib_written<T: serde::Serialize>(value: &T, room: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(room);
    ciborium::into_writer(value, &mut out).expect("ciborium writes");
    out
}

fn cbor_tokens(bytes: &[u8]) -> usize {
    parso_cbor::grammar::cbor::token::cursor(bytes).map(|t| t.unwrap()).count()
}

/// A CBOR document through the stages a MessagePack one goes through, beside the same
/// struct through `ciborium`; then the struct written, by the bytes written.
fn cbor_rows<T>(b: &Bench, name: &str, bytes: &[u8])
where
    T: for<'i> parso_cbor::Read<'i, parso_cbor::Cbor> + parso_cbor::Write<parso_cbor::Cbor> + serde::Serialize,
    T: for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let ours = parso_cbor::read::<T>(bytes).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    let control = cib_reads::<T>(bytes);
    assert!(!control || ours == cib::<T>(bytes), "{name}: the readers disagree");
    let written = parso_cbor::write(&ours).unwrap();
    // A struct's keys in the order of their bytes, `ciborium`'s in the
    // fields' order: alike once both are made deterministic.
    let deterministic = |b: &[u8]| parso_cbor::canonical(b).unwrap();
    assert!(deterministic(&written) == deterministic(&cib_written(&ours, 0)), "{name}: the writers disagree");
    let (n, tokens) = (bytes.len(), cbor_tokens(bytes));
    b.row(name, "scan", n, tokens, || { black_box(cbor_tokens(black_box(bytes))); });
    b.row(name, "walk", n, tokens, || { black_box(parso_cbor::read::<Skipped>(black_box(bytes)).unwrap()); });
    b.row(name, "typed", n, tokens, || { black_box(parso_cbor::read::<T>(black_box(bytes)).unwrap()); });
    b.row(name, "cib-skip", n, tokens, || { black_box(cib::<serde::de::IgnoredAny>(black_box(bytes))); });
    if control {
        b.row(name, "cib-typed", n, tokens, || { black_box(cib::<T>(black_box(bytes))); });
    }
    b.row(name, "write", written.len(), tokens, || { black_box(parso_cbor::write(black_box(&ours)).unwrap()); });
    b.row(name, "cib-write", written.len(), tokens, || { black_box(cib_written(black_box(&ours), 0)); });
}

/// A CBOR document nothing was tuned on, with no struct: the scan, the tree, and
/// `ciborium`'s tree as the control, which owns its strings where ours borrows them.
fn cbor_held_out_rows(b: &Bench, name: &str, bytes: &[u8]) {
    let ours = parso_cbor::read::<parso_cbor::Value>(bytes).unwrap();
    assert!(parso_cbor::write(&ours).unwrap() == bytes, "{name}: the tree doesn't write back");
    let (n, tokens) = (bytes.len(), cbor_tokens(bytes));
    b.row(name, "scan", n, tokens, || { black_box(cbor_tokens(black_box(bytes))); });
    b.row(name, "walk", n, tokens, || { black_box(parso_cbor::read::<Skipped>(black_box(bytes)).unwrap()); });
    b.row(name, "dom", n, tokens, || { black_box(parso_cbor::read::<parso_cbor::Value>(black_box(bytes)).unwrap()); });
    b.row(name, "cib-dom", n, tokens, || { black_box(cib::<ciborium::Value>(black_box(bytes))); });
}

fn bson_tokens(bytes: &[u8]) -> usize {
    parso_bson::grammar::bson::token::cursor(bytes).map(|t| t.unwrap()).count()
}

/// A BSON document through the same stages, beside the same struct through the `bson`
/// crate; then the struct written, by the bytes written.
fn bson_rows<T>(b: &Bench, name: &str, bytes: &[u8])
where
    T: for<'i> parso_bson::Read<'i, parso_bson::Bson> + parso_bson::Write<parso_bson::Bson> + serde::Serialize,
    T: for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let theirs = |bytes: &[u8]| bson::deserialize_from_slice::<T>(bytes).expect("bson reads");
    let ours = parso_bson::read::<T>(bytes).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    assert!(ours == theirs(bytes), "{name}: the readers disagree");
    let written = parso_bson::write(&ours).unwrap();
    assert!(written == bson::serialize_to_vec(&ours).unwrap(), "{name}: the writers disagree");
    let (n, tokens) = (bytes.len(), bson_tokens(bytes));
    b.row(name, "scan", n, tokens, || { black_box(bson_tokens(black_box(bytes))); });
    b.row(name, "walk", n, tokens, || { black_box(parso_bson::read::<Skipped>(black_box(bytes)).unwrap()); });
    b.row(name, "typed", n, tokens, || { black_box(parso_bson::read::<T>(black_box(bytes)).unwrap()); });
    b.row(name, "bson-skip", n, tokens, || { black_box(bson::deserialize_from_slice::<serde::de::IgnoredAny>(black_box(bytes)).unwrap()); });
    b.row(name, "bson-typed", n, tokens, || { black_box(theirs(black_box(bytes))); });
    b.row(name, "write", written.len(), tokens, || { black_box(parso_bson::write(black_box(&ours)).unwrap()); });
    b.row(name, "bson-write", written.len(), tokens, || { black_box(bson::serialize_to_vec(black_box(&ours)).unwrap()); });
}

/// A BSON document nothing was tuned on, with no struct: the scan, the tree, and the
/// `bson` crate's tree as the control, which owns its strings where ours borrows them.
fn bson_held_out_rows(b: &Bench, name: &str, bytes: &[u8]) {
    let ours = parso_bson::read::<parso_bson::Value>(bytes).unwrap();
    assert!(parso_bson::write(&ours).unwrap() == bytes, "{name}: the tree doesn't write back");
    let (n, tokens) = (bytes.len(), bson_tokens(bytes));
    b.row(name, "scan", n, tokens, || { black_box(bson_tokens(black_box(bytes))); });
    b.row(name, "walk", n, tokens, || { black_box(parso_bson::read::<Skipped>(black_box(bytes)).unwrap()); });
    b.row(name, "dom", n, tokens, || { black_box(parso_bson::read::<parso_bson::Value>(black_box(bytes)).unwrap()); });
    b.row(name, "bson-dom", n, tokens, || { black_box(bson::Document::from_reader(black_box(bytes)).unwrap()); });
}

/// How many tokens the lexer pulls from a MessagePack document.
fn msgpack_tokens(bytes: &[u8]) -> usize {
    parso_msgpack::grammar::msgpack::token::cursor(bytes).map(|t| t.unwrap()).count()
}

/// A MessagePack document through the stages a JSON one goes through, beside the same
/// struct through `rmp-serde`; then the struct written, by the bytes written.
fn msgpack_rows<T>(b: &Bench, name: &str, bytes: &[u8])
where
    T: for<'i> parso_msgpack::Read<'i, parso_msgpack::Msgpack> + parso_msgpack::Write<parso_msgpack::Msgpack> + serde::Serialize,
    T: for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let ours = parso_msgpack::read::<T>(bytes).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    let theirs = rmp_serde::from_slice::<T>(bytes).unwrap_or_else(|e| panic!("{name} rmp-serde: {e}"));
    assert!(ours == theirs, "{name}: the readers disagree");
    let written = parso_msgpack::write(&ours).unwrap();
    assert!(written == rmp_serde::to_vec_named(&ours).unwrap(), "{name}: the writers disagree");
    let (n, tokens) = (bytes.len(), msgpack_tokens(bytes));
    b.row(name, "scan", n, tokens, || { black_box(msgpack_tokens(black_box(bytes))); });
    b.row(name, "walk", n, tokens, || { black_box(parso_msgpack::read::<Skipped>(black_box(bytes)).unwrap()); });
    b.row(name, "typed", n, tokens, || { black_box(parso_msgpack::read::<T>(black_box(bytes)).unwrap()); });
    b.row(name, "rmp-skip", n, tokens, || { black_box(rmp_serde::from_slice::<serde::de::IgnoredAny>(black_box(bytes)).unwrap()); });
    b.row(name, "rmp-typed", n, tokens, || { black_box(rmp_serde::from_slice::<T>(black_box(bytes)).unwrap()); });
    b.row(name, "write", written.len(), tokens, || { black_box(parso_msgpack::write(black_box(&ours)).unwrap()); });
    b.row(name, "rmp-write", written.len(), tokens, || { black_box(rmp_serde::to_vec_named(black_box(&ours)).unwrap()); });
}

/// A MessagePack document nothing was tuned on, with no struct: the scan, the borrowed
/// tree, and `rmpv`'s borrowed tree as the control.
fn msgpack_held_out_rows(b: &Bench, name: &str, bytes: &[u8]) {
    let ours = parso_msgpack::read::<parso_msgpack::Value>(bytes).unwrap();
    assert!(parso_msgpack::write(&ours).unwrap() == bytes, "{name}: the tree doesn't write back");
    let (n, tokens) = (bytes.len(), msgpack_tokens(bytes));
    b.row(name, "scan", n, tokens, || { black_box(msgpack_tokens(black_box(bytes))); });
    b.row(name, "walk", n, tokens, || { black_box(parso_msgpack::read::<Skipped>(black_box(bytes)).unwrap()); });
    b.row(name, "dom", n, tokens, || { black_box(parso_msgpack::read::<parso_msgpack::Value>(black_box(bytes)).unwrap()); });
    b.row(name, "rmpv-dom", n, tokens, || { black_box(rmpv::decode::read_value_ref(&mut black_box(bytes)).unwrap()); });
}

fn held_out_rows(b: &Bench, name: &str, text: &str) {
    let tokens = parso_json::grammar::json::token::structural(text).unwrap().spans.len();
    let n = text.len();
    let ours = parso_json::read::<parso_json::Value>(text).unwrap();
    let written = parso_json::write(&ours).unwrap();
    let again = parso_json::read::<parso_json::Value>(&written).unwrap();
    assert!(ours == again, "{name}: the DOM doesn't write back");
    b.row(name, "scan", n, tokens, || { black_box(parso_json::grammar::json::token::structural(black_box(text)).unwrap()); });
    b.row(name, "dom", n, tokens, || { black_box(parso_json::read::<parso_json::Value>(black_box(text)).unwrap()); });
    b.row(name, "serde-dom", n, tokens, || { black_box(serde_json::from_str::<serde_json::Value>(black_box(text)).unwrap()); });
}

fn xml_rows<T>(b: &Bench, name: &str, root: &str, text: &str)
where
    T: ReadXml + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let xml = parso_xml::Xml::new();
    let tokens = parso_xml::grammar::xml::token::structural(text).unwrap().spans.len();
    let n = text.len();
    b.row(name, "scan-struct", n, tokens, || { black_box(parso_xml::grammar::xml::token::structural(black_box(text)).unwrap()); });
    b.row(name, "scan-spans", n, tokens, || { black_box(parso_xml::grammar::lex(black_box(text)).unwrap()); });
    b.row(name, "map-tokens", n, tokens, || {
        let spans = parso_xml::grammar::lex(black_box(text)).unwrap();
        black_box(by_grammar.map_tokens(black_box(text), &spans).unwrap());
    });
    b.row(name, "grammar-walk", n, tokens, || {
        let spans = parso_xml::grammar::lex(black_box(text)).unwrap();
        let kinds: Vec<u8> = spans.iter().map(|s| s.kind as u8).collect();
        black_box(parso_xml::grammar::xml::grammar::__parso_reduce_kinds(&kinds, &mut |_, _| {}).unwrap());
    });
    b.row(name, "events", n, tokens, || {
        let mut ev = xml.events(black_box(text));
        let mut c = 0usize;
        while let Some(e) = ev.next_event().unwrap() { black_box(&e); c += 1; }
        black_box(c);
    });
    b.row(name, "grammar", n, tokens, || { black_box(by_grammar.validate(black_box(text)).unwrap()); });
    b.row(name, "typed", n, tokens, || {
        let mut cur = Typed::new(xml.events(black_box(text)));
        black_box(cur.element::<T>(root).unwrap());
    });
    b.row(name, "quick-events", n, tokens, || {
        use quick_xml::events::Event as Q;
        let mut r = quick_xml::Reader::from_str(black_box(text));
        r.config_mut().trim_text(false);
        let mut c = 0usize;
        loop {
            let e = r.read_event().unwrap();
            if matches!(e, Q::Eof) { break; }
            black_box(&e);
            c += 1;
        }
        black_box(c);
    });
    b.row(name, "quick-serde", n, tokens, || { black_box(quick_xml::de::from_str::<T>(black_box(text)).unwrap()); });
}

/// The rows for a document read without a struct; only the capture's where `typed`
/// rows already gave the others.
fn event_rows(b: &Bench, name: &str, text: &str, typed_above: bool) {
    let xml = parso_xml::Xml::new();
    let mut ev = xml.events(text);
    loop {
        match ev.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) => {
                println!("{name:<24} rejected: {e}");
                return;
            }
        }
    }
    let tokens = parso_xml::grammar::xml::token::structural(text).unwrap().spans.len();
    let n = text.len();
    if !typed_above {
        b.row(name, "scan-struct", n, tokens, || { black_box(parso_xml::grammar::xml::token::structural(black_box(text)).unwrap()); });
        b.row(name, "events", n, tokens, || {
            let mut ev = xml.events(black_box(text));
            let mut c = 0usize;
            while let Some(e) = ev.next_event().unwrap() { black_box(&e); c += 1; }
            black_box(c);
        });
    }
    // The capture, on any document: the root's name is whatever the first start tag says.
    let root = {
        let mut ev = xml.events(text);
        loop {
            if let Some(parso_xml::Event::StartTag { name, .. }) = ev.next_event().unwrap() {
                break name;
            }
        }
    };
    let xml_deep = parso_xml::Xml::with_limits(parso_xml::Limits::depth(4096));
    let by_grammar_deep = parso_xml::grammar::XmlGrammar::with_limits(parso_xml::Limits::depth(4096)).unwrap();
    if !typed_above {
        b.row(name, "grammar", n, tokens, || { black_box(by_grammar_deep.validate(black_box(text)).unwrap()); });
    }
    b.row(name, "any", n, tokens, || {
        let mut cur = Typed::new(xml_deep.events(black_box(text)));
        black_box(cur.element::<parso_xml::Any>(root).unwrap());
    });
    b.row(name, "quick-events", n, tokens, || {
        use quick_xml::events::Event as Q;
        let mut r = quick_xml::Reader::from_str(black_box(text));
        r.config_mut().trim_text(false);
        loop {
            let e = r.read_event().unwrap();
            if matches!(e, Q::Eof) { break; }
            black_box(&e);
        }
    });
}

fn agree_json<T>(name: &str, text: &str)
where T: for<'i> parso_json::Read<'i, parso_json::Json> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let a = parso_json::read::<T>(text).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    let b = serde_json::from_str::<T>(text).unwrap_or_else(|e| panic!("{name} serde: {e}"));
    assert!(same_debug(&a, &b), "{name}: the readers disagree");
}

fn agree_xml<T>(name: &str, root: &str, text: &str)
where T: ReadXml + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let xml = parso_xml::Xml::new();
    let a = Typed::new(xml.events(text)).element::<T>(root).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    let b = quick_xml::de::from_str::<T>(text).unwrap_or_else(|e| panic!("{name} quick-xml: {e}"));
    if a == b {
        return;
    }
    // quick-xml's serde reader drops whitespace at the ends of text, and parso keeps a
    // run that isn't all whitespace as the document has it. So the two are held equal
    // up to that, on how they print, and the strings it touched are counted out loud.
    let (x, edge) = trimmed(&format!("{a:?}"));
    let (y, _) = trimmed(&format!("{b:?}"));
    if x == y {
        eprintln!("{name}: same as quick-xml but for {edge} strings whose outer whitespace quick-xml drops");
        return;
    }
    let at = x.bytes().zip(y.bytes()).position(|(p, q)| p != q).unwrap_or(x.len().min(y.len()));
    let from = (0..=at.saturating_sub(120)).rev().find(|&i| x.is_char_boundary(i) && y.is_char_boundary(i)).unwrap_or(0);
    let cut = |s: &str| s[from..].chars().take(260).collect::<String>();
    panic!("{name}: the readers disagree\n parso: {}\n quick: {}", cut(&x), cut(&y));
}

/// A `Debug` rendering with every string literal in it trimmed of the whitespace at
/// its ends, and how many literals that changed.
fn trimmed(debug: &str) -> (String, usize) {
    let (mut out, mut changed) = (String::with_capacity(debug.len()), 0);
    let mut rest = debug;
    while let Some(open) = rest.find('"') {
        out.push_str(&rest[..=open]);
        rest = &rest[open + 1..];
        // The literal ends at the first quote no backslash escapes.
        let (mut close, mut escaped) = (rest.len(), false);
        for (i, c) in rest.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => {
                    close = i;
                    break;
                }
                _ => {}
            }
        }
        let mut body = &rest[..close];
        let before = body.len();
        loop {
            let next = [" ", "\\n", "\\t", "\\r"].iter().find_map(|w| body.strip_prefix(w).or_else(|| body.strip_suffix(w)));
            match next {
                Some(shorter) => body = shorter,
                None => break,
            }
        }
        changed += (body.len() != before) as usize;
        out.push_str(body);
        rest = &rest[close..];
        if let Some(after) = rest.strip_prefix('"') {
            out.push('"');
            rest = after;
        }
    }
    out.push_str(rest);
    (out, changed)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("corpora directory"));
    let passes: usize = args.next().map_or(51, |v| v.parse().unwrap());
    let read = |g: &str, n: &str| std::fs::read_to_string(dir.join(g).join(n)).unwrap();
    parso_plan_lab::counters::prefer_p_core();
    let k = parso_plan_lab::counters::Kpc::open().ok();
    let ins = std::env::var_os("LAB_INS").is_some();
    let b = Bench { k: &k, passes, ins };
    print!("{:<24} {:<14} {:>8}", "document", "stage", if ins { "in/B     cy/B  on P" } else { "MB/s" });
    if k.is_some() { print!(" {:>8} {:>8} {:>5} {:>7}", "cy/tok", "in/tok", "IPC", "miss"); }
    println!();
    macro_rules! json { ($t:ty, $n:literal) => {{
        let text = read("json", $n);
        agree_json::<$t>($n, &text);
        json_rows::<$t>(&b, $n, &text);
    }}; }
    macro_rules! xml { ($t:ty, $n:literal, $root:literal) => {{
        let text = read("xml", $n);
        agree_xml::<$t>($n, $root, &text);
        xml_rows::<$t>(&b, $n, $root, &text);
    }}; }
    json!(Twitter, "twitter.json");
    json!(Twitter, "twitterescaped.json");
    json!(Citm, "citm_catalog.json");
    json!(Canada, "canada.json");
    json!(Vec<f64>, "numbers.json");
    json!(Mesh, "mesh.json");
    json!(Mesh, "mesh.pretty.json");
    json!(Vec<GithubEvent>, "github_events.json");
    json!(RandomDoc, "random.json");
    // The same document, its persons flattened (`FlatRandom`, docs.rs): two structs
    // and a tagged enum whose keys are the person's own, so every key is offered to
    // all three and the enum's are noted where they stand and read again at the end.
    let flat = read("json", "random.json");
    agree_json::<FlatRandom>("random.flat.json", &flat);
    json_rows::<FlatRandom>(&b, "random.flat.json", &flat);
    // Documents nothing was tuned on: five more of simdjson's examples, and four
    // made here from ones above, an indent of tabs, line ends of `\r\n`, and two with
    // every gap taken out. No struct is written for them: the scan, the DOM, and
    // serde_json's DOM as the control.
    for name in ["apache_builds.json", "gsoc-2018.json", "instruments.json", "marine_ik.json", "update-center.json"] {
        held_out_rows(&b, name, &read("json", name));
    }
    let citm = read("json", "citm_catalog.json");
    held_out_rows(&b, "citm_catalog.tabs.json", &citm.replace("    ", "\t"));
    held_out_rows(&b, "citm_catalog.crlf.json", &citm.replace('\n', "\r\n"));
    for name in ["citm_catalog", "twitter"] {
        let tree: serde_json::Value = serde_json::from_str(&read("json", &format!("{name}.json"))).unwrap();
        held_out_rows(&b, &format!("{name}.min.json"), &serde_json::to_string(&tree).unwrap());
    }
    // MessagePack: the JSON documents transcoded, the same structs. The two JSON
    // documents that are another's text spelled otherwise are one document here.
    macro_rules! msgpack { ($t:ty, $n:literal) => {{
        let bytes = parso_plan_lab::msgpack_of(&read("json", concat!($n, ".json")));
        msgpack_rows::<$t>(&b, concat!($n, ".msgpack"), &bytes);
    }}; }
    msgpack!(Twitter, "twitter");
    msgpack!(Citm, "citm_catalog");
    msgpack!(Canada, "canada");
    msgpack!(Vec<f64>, "numbers");
    msgpack!(Mesh, "mesh");
    msgpack!(Vec<GithubEvent>, "github_events");
    msgpack!(RandomDoc, "random");
    let flat = parso_plan_lab::msgpack_of(&read("json", "random.json"));
    msgpack_rows::<FlatRandom>(&b, "random.flat.msgpack", &flat);
    for name in ["apache_builds", "gsoc-2018", "instruments", "marine_ik", "update-center"] {
        let bytes = parso_plan_lab::msgpack_of(&read("json", &format!("{name}.json")));
        msgpack_held_out_rows(&b, &format!("{name}.msgpack"), &bytes);
    }
    // CBOR: the same documents and structs once more.
    macro_rules! cbor { ($t:ty, $n:literal) => {{
        let bytes = parso_plan_lab::cbor_of(&read("json", concat!($n, ".json")));
        cbor_rows::<$t>(&b, concat!($n, ".cbor"), &bytes);
    }}; }
    cbor!(Twitter, "twitter");
    cbor!(Citm, "citm_catalog");
    cbor!(Canada, "canada");
    cbor!(Vec<f64>, "numbers");
    cbor!(Mesh, "mesh");
    cbor!(Vec<GithubEvent>, "github_events");
    cbor!(RandomDoc, "random");
    for name in ["apache_builds", "gsoc-2018", "instruments", "marine_ik", "update-center"] {
        let bytes = parso_plan_lab::cbor_of(&read("json", &format!("{name}.json")));
        cbor_held_out_rows(&b, &format!("{name}.cbor"), &bytes);
    }
    // BSON: the documents that are an object, a document being one.
    macro_rules! bson { ($t:ty, $n:literal) => {{
        let bytes = parso_plan_lab::bson_of(&read("json", concat!($n, ".json")));
        bson_rows::<$t>(&b, concat!($n, ".bson"), &bytes);
    }}; }
    bson!(Twitter, "twitter");
    bson!(Citm, "citm_catalog");
    bson!(Canada, "canada");
    bson!(Mesh, "mesh");
    bson!(RandomDoc, "random");
    for name in ["apache_builds", "gsoc-2018", "instruments", "marine_ik", "update-center"] {
        let bytes = parso_plan_lab::bson_of(&read("json", &format!("{name}.json")));
        bson_held_out_rows(&b, &format!("{name}.bson"), &bytes);
    }
    xml!(RpmMetadata, "rpm_primary.xml", "metadata");
    xml!(RpmOther, "rpm_other.xml", "otherdata");
    xml!(Rss, "sample_rss.xml", "rss");
    xml!(Plist, "large.plist", "plist");
    xml!(Svg, "gigantic.svg", "svg");
    // The capture, on all six that had only it: three now read as structs above, and
    // three still don't, text and elements mixing in one (the office document) and the
    // other two being more schema than a lab wants to write out.
    for name in ["huge.xml", "medium.svg", "gigantic.svg", "libreoffice_document.fodt", "large.plist", "sample_rss.xml"] {
        event_rows(&b, name, &read("xml", name), matches!(name, "gigantic.svg" | "large.plist" | "sample_rss.xml"));
    }
    if let Some(k) = k { k.close(); }
}
