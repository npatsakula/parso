# parso-http

A reader of HTTP/1 messages by RFC 9112, in the crate `parso-http`: a request's or a response's head off the front of a buffer, the length of the body after it, and a chunked body.

## Reads

- `request(&[u8])` and `response(&[u8])` read a head strictly, under `HeadLimits::DEFAULT`. Each gives `Prefix::Value(head, bytes_taken)`, or `Prefix::Needed(n)` when the buffer ends before the head does; that is not an error, and the call is made again when more bytes have come (`Buffered` keeps them).
- `Parser::new(profile).with_limits(limits)` reads under another `Profile` or other `HeadLimits`.
- `Request` holds `method`, `target`, `minor` (the version's second number) and `headers`; `Response` holds `minor`, `status`, `reason` and `headers`. `Headers::value(name)` and `Headers::named(name)` look a header up in any case of letters.
- `Request::body_kind()` and `Response::body_kind(method)` say what follows the head by RFC 9112 §6.3: `BodyKind::Empty`, `Length(n)`, `Chunked`, `UntilClose` or `Tunnel`.
- `Chunked` reads a chunked body (§7.1) a `Piece` at a time: `Chunk { size, extensions }`, `Data(&[u8])` as much as the buffer holds, and `End { extensions, trailers }`.

Nothing is copied and nothing is kept between two reads: a head's parts are slices of the input, and a header's value is bytes.

## Profiles and limits

| | `Profile::Strict` (default) | `Profile::Compatible` | `Profile::Lenient` |
|---|---|---|---|
| a line's end | `\r\n` | `\r\n` or `\n` | `\r\n` or `\n` |
| a target | visible ASCII | UTF-8 | UTF-8, not beginning `:` |
| spaces between the first line's parts | one | one | any |
| a folded header (obs-fold) | refused | refused | a response's |

`Strict` refuses what RFC 9112 has a recipient refuse. `Compatible` is what `httparse` reads by default; `Lenient` is what it reads with every `allow_*` flag. `httparse`'s `ignore_invalid_headers_*` has no profile: a header one reader passes over and another reads is how a request is smuggled. The crate documentation has the full table.

Under every profile, a head that says the body's length two ways (two `Content-Length`s of other values, or one beside a `Transfer-Encoding`) is refused, where `httparse` reads it.

`HeadLimits::DEFAULT` is 100 headers, a head of 64 KiB and a line of 8 KiB; a head with no end is refused at the head limit rather than waited on. `ChunkLimits::DEFAULT` is a chunk line of 4 KiB, a body of any length, and the trailers under `HeadLimits::DEFAULT`.

Not here: a header's value read as anything but bytes, and a body decoded past its framing (gzip and the like).

## Example

```rust
use parso_http::{BodyKind, Parser, Prefix, Profile};

fn main() {
    let bytes = b"POST /submit HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\n\r\nhello";
    let (request, took) = parso_http::request(bytes).unwrap().value().expect("a whole head");
    assert_eq!((request.method, request.target), ("POST", "/submit"));
    assert_eq!(request.headers.value("host"), Some(&b"example.com"[..]));
    assert_eq!(request.body_kind().unwrap(), BodyKind::Length(5));
    assert_eq!(&bytes[took..], b"hello");

    // Cut short, the head asks for more bytes.
    assert!(matches!(parso_http::request(&bytes[..20]), Ok(Prefix::Needed(_))));

    // A newline alone ends a line under `Compatible`, not by default.
    let bare = b"GET / HTTP/1.1\nHost: a\n\n";
    assert!(parso_http::request(bare).is_err());
    assert!(Parser::new(Profile::Compatible).request(bare).unwrap().value().is_some());
}
```

## Testing

- `tests/agree.rs` holds each profile to `httparse` on what is a head, what it holds, how long it is, and what a buffer cut anywhere says: `Compatible` is `httparse` by default exactly, `Lenient` is `httparse` with every `allow_*` flag but for a target beginning with a colon, and `Strict` reads no head `httparse` does not.
- `tests/profiles.rs` names each place a profile and its `httparse` configuration part, with the rule that parts them.
- `tests/body.rs` checks §6.3's rules one by one and the chunked reader, held to `httparse`'s chunk size where both read one; `tests/pins.rs` pins heads and errors.
- `tools/plan-lab/src/bin/http.rs` measures reading heads beside `httparse`, on requests and responses generated from a fixed seed.
