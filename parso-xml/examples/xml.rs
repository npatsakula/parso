//! A demo of parso-xml: parse a sample document, print the event
//! stream, then the DOM, then the value-normalizing round trip.

use parso_xml::Event;
use parso_xml::Xml;

const DOC: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!-- a small mixed-content document -->
<library open=\"09:00\" note='quotes &amp; &#34;whims&#34;'>
  <book id=\"1\" available=\"yes\">
    <title>Tristram&amp;Shandy? Yes: vols 1&amp;2</title>
    <author>Sterne</author>
  </book>
  <book id='2'>
    <title>Math: x = y + <![CDATA[a < b && c > d]]></title>
  </book>
  Currently closed &#8212; come back tomorrow.
  <?schedule reopen=\"monday\"?>
</library>
";

fn main() {
    let by_grammar = parso_xml::grammar::XmlGrammar::new().unwrap();
    let xml = Xml::new();
    println!("== events ==");
    let mut events = xml.events(DOC);
    let mut depth = 0usize;
    while let Some(ev) = events.next_event().expect("the sample document walks") {
        match &ev {
            Event::StartTag { name, attrs, self_closing } => {
                let pad = "  ".repeat(depth);
                if attrs.is_empty() {
                    println!("{pad}<{name}{}", if *self_closing { "/" } else { "" });
                } else {
                    println!("{pad}<{name}");
                    for a in attrs {
                        println!("{pad}  {} = {}", a.name, a.value);
                    }
                    if *self_closing {
                        println!("{pad}/>");
                    }
                }
                if !*self_closing {
                    depth += 1;
                }
            }
            Event::EndTag { name } => {
                depth -= 1;
                println!("{}{}", "  ".repeat(depth), format!("</{name}>"));
            }
            Event::Text(t) => println!("{}text {:?}", "  ".repeat(depth), t),
            Event::Comment(c) => println!("{}comment {:?}", "  ".repeat(depth), c),
            Event::Cdata(c) => println!("{}cdata {:?}", "  ".repeat(depth), c),
            Event::PI { target, data } => {
                println!("{}pi {target} {data:?}", "  ".repeat(depth));
            }
        }
    }

    println!("\n== DOM ==");
    let dom = xml.dom(DOC).expect("the sample document builds a DOM");
    print_element(&dom.root, 0);

    println!("\n== grammar path ==");
    by_grammar.validate(DOC).expect("the grammar path accepts the sample");

    println!("\n== round trip (value-normalizing print) ==");
    let printed = parso_xml::grammar::round_trip(DOC).expect("the sample round-trips");
    println!("{printed}");

    // Zero-copy: a text run that is a single entity-free word borrows.
    let doc = "<a>hello</a>";
    let handle = Xml::new();
    let mut ev = handle.events(doc);
    let _ = ev.next_event(); // StartTag
    match ev.next_event().unwrap() {
        Some(Event::Text(t)) => {
            let borrowed = matches!(t, std::borrow::Cow::Borrowed(_));
            println!("\ntext `hello` borrows from the input: {borrowed}");
            assert!(t.as_ptr() >= doc.as_ptr());
        }
        other => panic!("unexpected: {other:?}"),
    }
}

fn print_element(el: &parso_xml::Element<'_>, depth: usize) {
    let pad = "  ".repeat(depth);
    let attrs = el
        .attrs
        .iter()
        .map(|a| format!(" {}={}", a.name, a.value))
        .collect::<String>();
    println!("{pad}<{}{attrs}>", el.name);
    for child in &el.children {
        match child {
            parso_xml::Node::Element(e) => print_element(e, depth + 1),
            parso_xml::Node::Text(t) => println!("{}  text {:?}", pad, t),
        }
    }
    println!("{pad}</{}>", el.name);
}
