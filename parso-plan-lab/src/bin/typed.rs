//! Typed reads on real documents, split into stages, beside the same structs
//! through serde. MB/s always; PMU counters too when run with sudo.
//!
//! The stages nest: `scan` finds tokens, `walk` adds the cursor and skips every
//! value, `typed` adds building them. So `walk - scan` is the cursor and
//! `typed - walk` is values. The structs read part of each document, as an
//! application would, and every pair of readers is checked to agree first.
//! They leave out fields that can be null, which `Option` fields reject by design.
//!
//! usage: typed CORPORA_DIR [PASSES]
#![allow(dead_code, non_snake_case)]
use parso_json::{Error, JsonSource, JsonTyped, ReadJson};
use parso_plan_lab::median;
use parso_xml::{ReadXml, Typed};
use serde::Deserialize;
use std::hint::black_box;
use std::time::Instant;

/// Every value skipped: the reader's cost with nothing built.
struct Skipped;
impl<'i> ReadJson<'i> for Skipped {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        cur.skip_value()?;
        Ok(Skipped)
    }
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Twitter { statuses: Vec<Status>, search_metadata: SearchMeta }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct SearchMeta { count: u64, max_id: u64, query: String, completed_in: f64 }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Status {
    id: u64, id_str: String, created_at: String, text: String, source: String,
    retweet_count: u64, favorite_count: u64, favorited: bool, lang: String,
    user: User,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct User {
    id: u64, name: String, screen_name: String, location: String, description: String,
    followers_count: u64, friends_count: u64, statuses_count: u64, verified: bool,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Citm { performances: Vec<Performance> }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Performance {
    #[field = "eventId"] #[serde(rename = "eventId")] event_id: u64,
    id: u64, start: u64,
    prices: Vec<Price>,
    #[field = "seatCategories"] #[serde(rename = "seatCategories")] seat_categories: Vec<SeatCategory>,
    #[field = "venueCode"] #[serde(rename = "venueCode")] venue_code: String,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Price {
    amount: u64,
    #[field = "audienceSubCategoryId"] #[serde(rename = "audienceSubCategoryId")] audience: u64,
    #[field = "seatCategoryId"] #[serde(rename = "seatCategoryId")] seat_category: u64,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct SeatCategory {
    areas: Vec<Area>,
    #[field = "seatCategoryId"] #[serde(rename = "seatCategoryId")] id: u64,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Area {
    #[field = "areaId"] #[serde(rename = "areaId")] id: u64,
    #[field = "blockIds"] #[serde(rename = "blockIds")] blocks: Vec<u64>,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Canada { features: Vec<Feature> }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Feature { properties: Properties, geometry: Geometry }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Properties { name: String }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Geometry {
    #[field = "type"] #[serde(rename = "type")] kind: String,
    coordinates: Vec<Vec<Vec<f64>>>,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Mesh {
    positions: Vec<f64>, normals: Vec<f64>, tex0: Vec<f64>, colors: Vec<u64>,
    indices: Vec<u64>, influences: Vec<Vec<f64>>,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct GithubEvent {
    id: String, #[field = "type"] #[serde(rename = "type")] kind: String,
    created_at: String, public: bool, actor: Actor, repo: Repo,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Actor { id: u64, login: String, url: String }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Repo { id: u64, name: String, url: String }

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct RandomDoc { id: u64, total: u64, result: Vec<Person> }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Person {
    id: u64, avatar: String, age: u64, admin: bool, name: String, company: String,
    phone: String, email: String,
    #[field = "birthDate"] #[serde(rename = "birthDate")] birth_date: String,
    friends: Vec<Friend>,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
struct Friend { id: u64, name: String, phone: String }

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
    #[attr] #[serde(rename = "@epoch")] epoch: u64,
    #[attr] #[serde(rename = "@ver")] ver: String,
    #[attr] #[serde(rename = "@rel")] rel: String,
}

#[derive(ReadXml, Deserialize, Debug, PartialEq)]
#[serde(rename = "otherdata")]
struct RpmOther { package: Vec<RpmOtherPackage> }
#[derive(ReadXml, Deserialize, Debug, PartialEq)]
struct RpmOtherPackage {
    #[attr] #[serde(rename = "@pkgid")] pkgid: String,
    #[attr] #[serde(rename = "@name")] name: String,
    #[attr] #[serde(rename = "@arch")] arch: String,
    version: RpmVersion,
    changelog: Vec<RpmChange>,
}
/// Attributes and text on one element, which the derive doesn't do, so by hand.
#[derive(Deserialize, Debug, PartialEq)]
struct RpmChange {
    #[serde(rename = "@author")] author: String,
    #[serde(rename = "@date")] date: u64,
    #[serde(rename = "$text")] text: String,
}
impl ReadXml for RpmChange {
    type State = (String, u64);
    fn head(h: &parso_xml::ElementHead<'_>) -> Result<(String, u64), parso_xml::Error> {
        Ok((h.require("author")?, h.require("date")?))
    }
    fn body<S: parso_xml::EventSource>(cur: &mut Typed<S>, (author, date): (String, u64), _: bool) -> Result<RpmChange, parso_xml::Error> {
        Ok(RpmChange { author, date, text: cur.text()?.into_owned() })
    }
}

/// Times `f`, and counts it when `k` is there.
struct Bench<'a> { k: &'a Option<parso_plan_lab::counters::Kpc>, passes: usize }
impl Bench<'_> {
    fn row(&self, doc: &str, stage: &str, size: usize, tokens: usize, mut f: impl FnMut()) {
        // LAB_ONLY=doc/stage narrows the run, to hold one stage under a profiler.
        if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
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
    T: for<'i> ReadJson<'i> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let tokens = parso_json::scan_structural(text).unwrap().spans.len();
    let n = text.len();
    b.row(name, "scan", n, tokens, || { black_box(parso_json::scan_structural(black_box(text)).unwrap()); });
    b.row(name, "walk", n, tokens, || { black_box(parso_json::read::<Skipped>(black_box(text)).unwrap()); });
    b.row(name, "typed", n, tokens, || { black_box(parso_json::read::<T>(black_box(text)).unwrap()); });
    b.row(name, "serde-skip", n, tokens, || { black_box(serde_json::from_str::<serde::de::IgnoredAny>(black_box(text)).unwrap()); });
    b.row(name, "serde-typed", n, tokens, || { black_box(serde_json::from_str::<T>(black_box(text)).unwrap()); });
}

fn xml_rows<T>(b: &Bench, name: &str, root: &str, text: &str)
where
    T: ReadXml + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let xml = parso_xml::Xml::new().unwrap();
    let tokens = parso_xml::xmllex::structural(text).unwrap().spans.len();
    let n = text.len();
    b.row(name, "scan-struct", n, tokens, || { black_box(parso_xml::xmllex::structural(black_box(text)).unwrap()); });
    b.row(name, "events", n, tokens, || {
        let mut ev = xml.events(black_box(text));
        let mut c = 0usize;
        while let Some(e) = ev.next_event().unwrap() { black_box(&e); c += 1; }
        black_box(c);
    });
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

fn event_rows(b: &Bench, name: &str, text: &str) {
    let xml = parso_xml::Xml::new().unwrap();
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
    let tokens = parso_xml::xmllex::structural(text).unwrap().spans.len();
    let n = text.len();
    b.row(name, "scan-struct", n, tokens, || { black_box(parso_xml::xmllex::structural(black_box(text)).unwrap()); });
    b.row(name, "events", n, tokens, || {
        let mut ev = xml.events(black_box(text));
        let mut c = 0usize;
        while let Some(e) = ev.next_event().unwrap() { black_box(&e); c += 1; }
        black_box(c);
    });
    // The capture, on any document: the root's name is whatever the first start tag says.
    let root = {
        let mut ev = xml.events(text);
        loop {
            if let Some(parso_xml::Event::StartTag { name, .. }) = ev.next_event().unwrap() {
                break name;
            }
        }
    };
    let xml_deep = parso_xml::Xml::with_max_depth(4096).unwrap();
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

/// Floats a relative 1e-9 apart count as equal: `serde_json` by default doesn't
/// round them exactly. Everything else has to match to the byte.
fn same_debug<T: std::fmt::Debug>(a: &T, b: &T) -> bool {
    fn tokens(s: String) -> Vec<String> {
        s.split_inclusive(|c: char| !(c.is_ascii_digit() || c == '.' || c == 'e' || c == '-')).map(str::to_string).collect()
    }
    let (x, y) = (tokens(format!("{a:?}")), tokens(format!("{b:?}")));
    x.len() == y.len() && x.iter().zip(&y).all(|(p, q)| {
        p == q || {
            let (u, v) = (p.trim_end_matches(|c: char| !c.is_ascii_digit()), q.trim_end_matches(|c: char| !c.is_ascii_digit()));
            matches!((u.parse::<f64>(), v.parse::<f64>()), (Ok(m), Ok(n)) if (m - n).abs() <= 1e-9 * m.abs().max(n.abs()))
        }
    })
}

fn agree_json<T>(name: &str, text: &str)
where T: for<'i> ReadJson<'i> + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let a = parso_json::read::<T>(text).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    let b = serde_json::from_str::<T>(text).unwrap_or_else(|e| panic!("{name} serde: {e}"));
    assert!(same_debug(&a, &b), "{name}: the readers disagree");
}

fn agree_xml<T>(name: &str, root: &str, text: &str)
where T: ReadXml + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug {
    let xml = parso_xml::Xml::new().unwrap();
    let a = Typed::new(xml.events(text)).element::<T>(root).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    let b = quick_xml::de::from_str::<T>(text).unwrap_or_else(|e| panic!("{name} quick-xml: {e}"));
    assert!(a == b, "{name}: the readers disagree");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("corpora directory"));
    let passes: usize = args.next().map_or(51, |v| v.parse().unwrap());
    let read = |g: &str, n: &str| std::fs::read_to_string(dir.join(g).join(n)).unwrap();
    parso_plan_lab::counters::prefer_p_core();
    let k = parso_plan_lab::counters::Kpc::open().ok();
    let b = Bench { k: &k, passes };
    print!("{:<24} {:<14} {:>8}", "document", "stage", "MB/s");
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
    xml!(RpmMetadata, "rpm_primary.xml", "metadata");
    xml!(RpmOther, "rpm_other.xml", "otherdata");
    // No structs for these: their elements repeat in no fixed order, or mix with text,
    // and a derived struct reads children in document order. The event walk and `Any`.
    for name in ["huge.xml", "medium.svg", "gigantic.svg", "libreoffice_document.fodt", "large.plist", "sample_rss.xml"] {
        event_rows(&b, name, &read("xml", name));
    }
    if let Some(k) = k { k.close(); }
}
