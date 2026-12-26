# Records — design note

Lines of fields read into types, built November 2026 for logs and other
text that is a line a record. The code is `parso-record/src/lib.rs`, the
derives `parso-macros/src/derive_scan.rs`, the page a user reads first the
facade's `parso::record`, and four formats written out
`parso-plan-lab/src/logs.rs`.

## Why it is not a grammar

`parser!` decides tokens first and syntax after. A log line can't be read
that way: `12` is a number, part of a time and part of an address by where
it stands, and "everything to the end of the line" is no token beside
others. What a line has instead is a fixed order of fields, so nothing has
to be decided ahead of its place, and what is left to prove is small enough
to prove by the types.

So there are two tiers. In the grammar tier the proofs are global, of a
whole language. Here a type is a rule, a struct a sequence and an enum a
choice, there is no recursion, and what a type has to say of itself is two
sets of bytes.

## A field ends itself, or is ended

A value that knows where it ends is a `Scan`:

```rust
pub trait Scan<'i>: Sized {
    const FIRST: ByteSet;     // the bytes one can begin with
    const CONTINUE: ByteSet;  // the bytes that could make a complete one longer
    const WHAT: &'static str; // what an error calls one
    fn scan(input: &'i [u8], at: &mut usize) -> Result<Self, Error>; // parso::Error
}
```

The integers and the floats, `bool`, the three address types, a derived
record, an enum of keywords, and `parso_json::Inline<T>`, a JSON value by
its brackets and quotes.

Text does not know where it ends, and is ended by what follows it in the
pattern: `word` to a space, `until` a literal, `rest` to the end of the
line. What is made of the bytes is any function's, `#[scan(with = path)]`:
`str::parse`, another format's `read`. Its error is placed where the field
stands. `with_bytes` hands it the bytes and not text. `Print` being
ours and such a field's type often not, `#[scan(print = path)]` names what
writes it, `record::display` for anything `Display`.

The sets are associated constants and not values built at start: nothing
is initialised, nothing is behind a lock, and a check of two of them is a
`const` expression.

## The one rule

A record can be read one way if what follows a field that ends itself
begins with no byte the field could go on with:

```rust
const _: () = assert!(apart(<u16 as Scan>::CONTINUE, SPACE), "…");
```

The derive emits one a field, outside the `impl` with the type's lifetime
made `'static`, spanned at the field's type. Because it is asked of the
types, it holds for a type the derive never sees inside of and for a
record inside a record: a record's own `FIRST` and `CONTINUE` are its
first and last pieces'. Two more are the same rule: a space against a
field that could begin with one, a `none` against the value it stands for.

A record of a type parameter can't be asked beside its `impl`, there being
no type yet. Its assertions are `const { … }` blocks inside `scan`, so
each type it is made with is asked when that `scan` is compiled, and the
error names the instance, `<Pair<u8, u32> as Scan>::scan`.

## One of several

An enum is tried a variant at a time, and the derive shows that the order
does not matter. `told_apart` walks two patterns from their starts for as
long as they must read the same bytes:

- literals that differ are apart, and a literal and a space;
- one type that ends itself, in the same place, reads the same bytes in
  both; so does text ended by the same thing; and a word of text where the
  other has a literal and then a space is that literal. The walk goes on;
- two things only their types can speak for become an assertion, `apart`
  of the two `FIRST`s;
- all of one pattern the beginning of the other is no ambiguity: the
  longer is tried first, and the bytes it goes on with are in the enum's
  `CONTINUE`, so the one rule above covers `INFO` beside `INFORM`;
- text against anything else is not shown, and the enum is refused with
  both variants named.

`#[scan(ordered)]` gives the proof up. `#[scan(other)]` is the variant for
a line that is none of the rest, and makes the enum a whole line's: another
variant is the line only if it is all of it.

The proof is conservative. It stops where two different types that end
themselves stand, `u32` against `u64`; at text ended by a literal; and a
record inside a variant is its `FIRST` and nothing more. Each asks for
`ordered` where no line is in fact both. Publishing more than `FIRST` from
a type, an automaton as a constant, would take the first and the last.

## A variant that isn't the line

Every reader has a twin that builds no error, `try_literal`, `try_word`
and the rest, and a field that ends itself is not begun unless the byte
there is in its `FIRST`. An enum reads by the twins. Where no variant
reads, a cold function reads each again for its error and gives the one
that read furthest, or the enum's own where none read a byte.

## Reading

`scan` reads a line. `records` reads a buffer, nothing kept, an error a
line and the next line read after it, and `split(n)` cuts the buffer at
line ends for threads. `lines` reads a stream: one line held, a record
borrowing it until the next is read, which is why it is a method that
lends and not an `Iterator`.

## Another format in a line

Two ways, by where the value stands. At the end of the line it is text to
the end, handed to `parso_json::read` by `with`. Anywhere else it must end
itself, and JSON can: `Inline<T>` finds the extent by brackets and quotes
and hands that to the same reader, which judges what is between them.

A reader a line was an allocation a line, two of them. `parso_json`'s
reader now leaves its token buffers to the thread's next reader when they
are small, which is a thread-local of two empty vectors and the only state
in the tier; see BENCHMARKS.md for what it bought and what it did not.

## CSV

A CSV row has no pattern and nothing to prove: a cell is ended by the
delimiter or the row's end whatever is in it. `#[scan(csv)]` on a struct
emits a cell read a field, `csv::cell`, quoted or not, and makes each into
its field by `csv::FromCell`: text as it stands, any `Scan` read from the
whole cell, so every type a pattern takes a cell takes. The row is a `Scan`
itself, of any first byte, which is what lets `scan`, `records` and `lines`
read it with nothing new, the cells by place. `csv::rows` reads a file
under a header: where the header is the fields in their order it is
`records`, and where it is not, each of the file's columns is mapped to a
field or to none once, and a row is read by `Row::mapped`, which the derive
emits beside `scan`, a cell at a time into whichever field its column is.
The code is `parso-record/src/csv.rs` and
`parso-macros/src/derive_scan/csv.rs`.

A borrowed field can't hold a quote written twice, there being no bytes in
the input that are its value; the error says to make it a `Cow<str>`.

## What it costs

One pass, no token, no tree: 13 to 14 instructions a byte on the lab's
three text formats. Figures and controls are in BENCHMARKS.md.

## Not done

- A record of more than one line, but for a CSV row with a newline in
  quotes, which `records` reads and `split` and `lines` do not.
- `records` says where by the byte; `line_of` turns it into a line by
  counting.
- JSON a line is still slower than `serde_json` a line, 0.85 of it by
  cycles: a document is read into tokens and then from them, and on
  thirteen short tokens each pass costs most of what one pass does.
  BENCHMARKS.md has the count.
