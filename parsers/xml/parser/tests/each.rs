//! `Typed::each`: a record at a time, the rest passed over.

use parso_xml::{ReadXml, Typed, Xml};
use proptest::prelude::*;
use std::io::Read;

#[derive(ReadXml, Debug, PartialEq, Clone)]
struct Item {
    #[xml(attr)]
    id: u64,
    title: String,
}

#[derive(ReadXml, Debug, PartialEq)]
struct Channel {
    item: Vec<Item>,
}

fn both(doc: &str, within: &[&'static str], tag: &'static str) -> Result<Vec<Item>, String> {
    let xml = Xml::new();
    let mut a = Vec::new();
    let ra = Typed::new(xml.events(doc)).each::<Item>(within, tag, |i| Ok(a.push(i)));
    for window in [5, 64] {
        let mut b = Vec::new();
        let rb = Typed::new(xml.events_reader(doc.as_bytes()).with_window(window)).each::<Item>(within, tag, |i| Ok(b.push(i)));
        match (&ra, &rb) {
            (Ok(n), Ok(m)) => {
                assert_eq!((n, &a), (m, &b), "{doc}");
                assert_eq!(*n, a.len());
            }
            (Err(e), Err(g)) => assert_eq!(e.to_string(), g.to_string(), "{doc}"),
            _ => panic!("the walks disagree on {doc}: {ra:?} {rb:?}"),
        }
    }
    ra.map(|_| a).map_err(|e| e.to_string())
}

#[test]
fn records_under_their_path_others_passed_over() {
    let doc = "<?xml version='1.0'?><!-- c --><rss v='2'>\
               <head><item id='0'><title>not here</title></item></head>\
               <channel><title>c</title>text<item id='1'><title>a</title></item>\
               <note><item id='9'><title>nested</title></item></note>\
               <item id='2'><title>b</title><extra/></item><![CDATA[x]]></channel>\
               <channel><item id='3'><title>the second channel</title></item></channel>\
               <tail/></rss>";
    let items = both(doc, &["rss", "channel"], "item").unwrap();
    assert_eq!(items, vec![Item { id: 1, title: "a".into() }, Item { id: 2, title: "b".into() }]);
    // The document element's own children.
    let items = both("<a><item id='5'><title>t</title></item><b/></a>", &["a"], "item").unwrap();
    assert_eq!(items.len(), 1);
    // Empty, or none there: nothing read.
    assert_eq!(both("<rss/>", &["rss"], "item").unwrap(), vec![]);
    assert_eq!(both("<rss><channel/><x/></rss>", &["rss", "channel"], "item").unwrap(), vec![]);
    assert_eq!(both("<rss><channel></channel></rss>", &["rss", "channel"], "item").unwrap(), vec![]);
}

#[test]
fn what_each_refuses() {
    let e = both("<rss><head/></rss>", &["rss", "channel"], "item").unwrap_err();
    assert!(e.contains("missing") && e.contains("<channel>"), "{e}");
    let e = both("<feed/>", &["rss"], "item").unwrap_err();
    assert!(e.contains("<rss>"), "{e}");
    let e = both("<rss><item id='x'><title/></item></rss>", &["rss"], "item").unwrap_err();
    assert!(e.contains("rss.item[0]"), "{e}");
    assert!(both("<rss>", &["rss"], "item").is_err());
    assert!(both("<rss/>", &[], "item").is_err());
    // An error of `f` ends the loop, as it is.
    let mut seen = 0;
    let e = parso_xml::each::<Item>("<r><item id='1'><title/></item><item id='2'><title/></item></r>", &["r"], "item", |_| {
        seen += 1;
        Err(parso_xml::Error::custom("enough"))
    })
    .unwrap_err();
    assert_eq!((seen, e.to_string().contains("enough")), (1, true));
}

/// A document made as it is read: a million records streamed in a window
/// of 4 KiB, none kept.
#[test]
fn a_long_document_in_the_memory_of_one_record() {
    struct Gen {
        n: u64,
        at: u64,
        buf: Vec<u8>,
        pos: usize,
        done: bool,
    }
    impl Read for Gen {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
                if self.at == 0 {
                    self.buf.extend_from_slice(b"<feed><list>");
                }
                if self.at < self.n {
                    self.buf.extend_from_slice(format!("<item id='{0}'><title>t{0}</title></item>", self.at).as_bytes());
                    self.at += 1;
                } else if !self.done {
                    self.buf.extend_from_slice(b"</list></feed>");
                    self.done = true;
                } else {
                    return Ok(0);
                }
            }
            let k = out.len().min(self.buf.len() - self.pos);
            out[..k].copy_from_slice(&self.buf[self.pos..self.pos + k]);
            self.pos += k;
            Ok(k)
        }
    }
    let n = 1_000_000;
    let mut sum = 0u64;
    let read = Typed::new(Xml::new().events_reader(Gen { n, at: 0, buf: Vec::new(), pos: 0, done: false }).with_window(4096))
        .each::<Item>(&["feed", "list"], "item", |i| {
            assert_eq!(i.title, format!("t{}", i.id));
            sum += i.id;
            Ok(())
        })
        .unwrap();
    assert_eq!((read as u64, sum), (n, n * (n - 1) / 2));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    /// What `each` hands over is what `read` makes of the container whole.
    #[test]
    fn each_is_read_one_at_a_time(items in prop::collection::vec((any::<u64>(), "[a-z<>&]{0,6}", any::<bool>()), 0..8)) {
        let mut doc = String::from("<rss><channel>");
        for (id, title, noise) in &items {
            if *noise {
                doc.push_str("<other a='1'><item id='0'><title/></item></other>");
            }
            let title = title.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            doc.push_str(&format!("<item id='{id}'><title>{title}</title></item>"));
        }
        doc.push_str("</channel></rss>");
        let whole: Channel = Typed::new(Xml::new().events(&doc)).element::<Rss>("rss").unwrap().channel;
        prop_assert_eq!(both(&doc, &["rss", "channel"], "item").unwrap(), whole.item);
    }
}

#[derive(ReadXml, Debug, PartialEq)]
struct Rss {
    channel: Channel,
}
