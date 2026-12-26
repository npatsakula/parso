# parso-xml

A reader and writer of XML 1.0 documents in UTF-8, with namespaces matched by URI, in the crate `parso-xml`, with its derives in `parso-xml-derive`.

## Reads / writes

- `read::<T>(text, "root")` reads the document element named `root` as a type that derives `ReadXml`; `read_with` does the same under other `Limits`.
- `each::<T>(text, &["rss", "channel"], "item", f)` reads each `<item>` under `<rss><channel>` and hands it to `f`, keeping none; `Typed::each` does the same over any event source.
- `events(text)` walks a document as `Event`s (`next_event`), borrowing names, comments, CDATA and entity-free text from the input. `dom(text)` builds a `Document` of `Element`s and `Node`s.
- `Xml::with_limits(limits)` is a handle with another nesting limit; `Xml::events_reader(impl io::Read)` streams events from a byte source through a window, 8 KiB to start and grown up to `DEFAULT_MAX_WINDOW` (64 MiB) for a long token.
- `write(&v, "root")` and `write_into(&v, "root", &mut String)` write a type that derives `WriteXml`; `Writer` writes elements by hand.

Elements nest 128 deep by default. Text in an `Event` is exact, whitespace included; `ReadXml` drops the runs that are only whitespace. End-tag names are matched, attributes must be unique, and a reference must name a character.

Not read: DTD entities and validation (only the five predefined entities and numeric references; `&nbsp;` is an error, and a `<!DOCTYPE` is passed over), encodings other than UTF-8, line-ending normalization (`\r\n` in text stays), and the Name production (a name is what the token takes). An attribute is matched by its name as written, prefix included. `]]>` in text is read as text.

## Derive

`ReadXml` and `WriteXml` read a struct from one element and an enum as one of several elements, a variant each. XML's own keys, in `#[xml(...)]`:

- `attr` on a field: an attribute, not a child element.
- `text` on a field: the element's own text, CDATA included.
- `ns = "uri"` on a struct or an enum: its element is matched by namespace URI whatever the prefix, and written with `xmlns`.

Of the shared keys XML reads only `name`, `rename_all` and `deny_unknown`, and refuses the others. The rules for fields, `Vec` and `Option` are in [docs/derive.md](../../docs/derive.md#xml).

## Example

```rust
use parso_xml::{Event, ReadXml, WriteXml};

#[derive(ReadXml, WriteXml, Debug, PartialEq)]
struct Book {
    #[xml(attr)]
    id: u64,
    title: String,
    #[parso(name = "author")]
    authors: Vec<String>,
}

fn main() -> Result<(), parso_xml::Error> {
    let doc = r#"<book id="7"><title>Dune</title><author>Frank Herbert</author></book>"#;
    let book: Book = parso_xml::read(doc, "book")?;
    assert_eq!(book.authors, ["Frank Herbert"]);
    assert_eq!(parso_xml::write(&book, "book")?, doc);

    let mut events = parso_xml::events(doc);
    assert!(matches!(events.next_event()?, Some(Event::StartTag { name: "book", .. })));
    Ok(())
}
```

## Testing

- `tests/xml.rs`: the emitted scanner against the runtime tables, a corpus of malformed documents, and the streaming walk against the grammar's verdict on every malformed input, with property tests.
- `tests/write.rs`: what the writer writes, read back by the derive, the events and `quick-xml`, and held against `quick-xml`'s writer writing the same tree.
- `tests/typed.rs`, `tests/each.rs`, `tests/ns.rs`: the typed reader over the resident and streaming walks, against the DOM, with error paths pinned; records one at a time; namespaces by URI.
- `tests/fixtures.rs`: documents taken from deser-xml's test suite.
- `tools/plan-lab/src/bin/xmlagree.rs` compares each document's events with `quick-xml`'s, then the resident walk, the streaming walk and the grammar with each other, over the files in `tools/plan-lab/corpora.txt` (roxmltree's and quick-xml's) and with damage.
