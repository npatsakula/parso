//! Does the XML event walk read the real documents, and read them right? Each file's
//! events against quick-xml's, one by one, then the three walks that must agree with each
//! other: resident, streaming and the grammar's verdict, on the documents and on seeded
//! damage to them. The first disagreement on a document is printed.

use parso_plan_lab::{MANIFEST, corpora};
use parso_xml::{Event, Xml};
use quick_xml::events::Event as Q;

/// One event in a form both readers can produce. Self-closing is kept, and blank text
/// outside the root is dropped because parso has none to report.
fn ours(ev: &Event<'_>) -> String {
    match ev {
        Event::StartTag { name, attrs, self_closing } => {
            let a: Vec<String> = attrs.iter().map(|a| format!("{}={:?}", a.name, a.value)).collect();
            format!("start {name} {a:?} {self_closing}")
        }
        Event::EndTag { name } => format!("end {name}"),
        Event::Text(t) => format!("text {t:?}"),
        Event::Comment(c) => format!("comment {c:?}"),
        Event::Cdata(c) => format!("cdata {c:?}"),
        Event::PI { target, data } => format!("pi {target} {data:?}"),
    }
}

/// The quick-xml side: parso replaces a tab or a line end in a value with a space, as the
/// spec's attribute normalization says, so this does too.
fn start(e: &quick_xml::events::BytesStart<'_>, empty: bool) -> String {
    let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
    let a: Vec<String> = e
        .attributes()
        .map(|a| {
            let a = a.expect("quick-xml reads the attribute");
            let v = a.unescape_value().expect("quick-xml decodes the value").replace(['\t', '\n', '\r'], " ");
            format!("{}={v:?}", String::from_utf8_lossy(a.key.as_ref()))
        })
        .collect();
    format!("start {name} {a:?} {empty}")
}

fn pi(body: &str) -> String {
    let (target, data) = match body.find(char::is_whitespace) {
        Some(i) => (&body[..i], body[i..].trim()),
        None => (body, ""),
    };
    format!("pi {target} {data:?}")
}

fn quick(text: &str) -> Result<Vec<String>, String> {
    let mut r = quick_xml::Reader::from_str(text);
    let mut out = Vec::new();
    let mut depth = 0usize;
    loop {
        let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        match r.read_event().map_err(|e| e.to_string())? {
            Q::Start(e) => {
                depth += 1;
                out.push(start(&e, false));
            }
            Q::Empty(e) => out.push(start(&e, true)),
            Q::End(e) => {
                depth -= 1;
                out.push(format!("end {}", s(e.name().as_ref())));
            }
            Q::Text(t) => {
                let v = t.unescape().map_err(|e| e.to_string())?;
                if depth > 0 || !v.trim().is_empty() {
                    out.push(format!("text {v:?}"));
                }
            }
            Q::CData(c) => out.push(format!("cdata {:?}", s(&c))),
            Q::Comment(c) => out.push(format!("comment {:?}", s(&c))),
            Q::Decl(d) => out.push(pi(&s(&d))),
            Q::PI(p) => out.push(pi(&s(&p))),
            Q::DocType(_) => {}
            Q::Eof => return Ok(out),
        }
    }
}

/// Events, then the error if the walk ended on one.
fn resident(xml: &Xml, text: &str) -> (Vec<String>, Option<String>) {
    let mut ev = xml.events(text);
    let mut out = Vec::new();
    loop {
        match ev.next_event() {
            Ok(Some(e)) => out.push(ours(&e)),
            Ok(None) => return (out, None),
            Err(e) => return (out, Some(e.to_string())),
        }
    }
}

fn streaming(xml: &Xml, text: &str, window: usize) -> (Vec<String>, Option<String>) {
    let mut ev = xml.events_reader(text.as_bytes()).with_window(window);
    let mut out = Vec::new();
    loop {
        match ev.next_event() {
            Ok(Some(e)) => out.push(ours(&e)),
            Ok(None) => return (out, None),
            Err(e) => return (out, Some(e.to_string())),
        }
    }
}

fn first_difference(a: &[String], b: &[String]) -> String {
    let i = a.iter().zip(b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
    let cut = |s: Option<&String>| s.map_or("<none>".to_string(), |s| s.chars().take(160).collect());
    format!("at event {i} of {}/{}:\n    {}\n    {}", a.len(), b.len(), cut(a.get(i)), cut(b.get(i)))
}

fn main() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let dir = std::env::args().nth(1).expect("corpora directory");
    let xml = Xml::new();
    let mut failed = false;
    for d in corpora(dir.as_ref(), MANIFEST) {
        if d.grammar != "xml" {
            continue;
        }
        let (mine, err) = resident(&xml, &d.text);
        let verdict = match &err {
            Some(e) => format!("REFUSED: {e}"),
            None => format!("{} events", mine.len()),
        };
        let theirs = quick(&d.text);
        let against = match &theirs {
            Err(e) => {
                failed = true;
                format!("quick-xml failed: {e}")
            }
            Ok(q) if *q == mine => "same as quick-xml".to_string(),
            Ok(q) => {
                failed = true;
                format!("DIFFERS {}", first_difference(&mine, q))
            }
        };
        let streamed = streaming(&xml, &d.text, 64 * 1024);
        let stream = if streamed == (mine.clone(), err.clone()) {
            "streaming same"
        } else {
            failed = true;
            "STREAMING DIFFERS"
        };
        let grammar = by_grammar.validate(&d.text);
        let parse = if grammar.is_ok() == err.is_none() {
            "grammar same"
        } else {
            failed = true;
            "GRAMMAR DIFFERS"
        };
        failed |= err.is_some();
        println!("{}: {verdict}, {against}, {stream}, {parse}", d.name);

        let mut seed = 0x9E3779B97F4A7C15u64 ^ d.name.len() as u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let head: String = d.text.chars().take(32 * 1024).collect();
        let (mut ok, mut bad, mut wrong) = (0, 0, 0);
        for _ in 0..200 {
            let mut t = head.clone();
            let mut at = next(t.len() + 1);
            while !t.is_char_boundary(at) {
                at -= 1;
            }
            match next(3) {
                0 => t.truncate(at),
                1 => t.insert(at, ['<', '&', '"', '\'', '>', '-', '?', ']', 'é', '\\'][next(10)]),
                _ => {
                    if at < t.len() {
                        t.remove(at);
                    }
                }
            }
            let r = resident(&xml, &t);
            let s = streaming(&xml, &t, 1 + next(4096));
            let g = by_grammar.validate(&t).is_ok();
            if r.1.is_some() { bad += 1 } else { ok += 1 }
            if r != s || g != r.1.is_none() {
                wrong += 1;
                if wrong == 1 {
                    println!(
                        "  damage disagrees at byte {at}: resident {:?}, streaming {:?}, grammar {g}",
                        r.1, s.1
                    );
                    if r.0 != s.0 {
                        println!("  {}", first_difference(&r.0, &s.0));
                    }
                }
            }
        }
        failed |= wrong > 0;
        println!("  damage: {ok} read, {bad} refused, {wrong} disagree");
    }
    std::process::exit(failed as i32);
}
