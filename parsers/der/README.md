# parso-der

A reader and writer of DER, the distinguished encoding of ASN.1 in ITU-T X.690, with X.509 certificates as RFC 5280 has them, in the crate `parso-der`, with its derives in `parso-der-derive`.

## Reads / writes

- `read::<T>(&[u8])` reads one value and requires the input to end there; `read_with` does the same under other `Limits`.
- `read_prefix` reads one value off the front of a buffer and returns `Prefix::Value(v, bytes_taken)`, or `Prefix::Needed(n)` where the buffer ends inside it; `Buffered` is the loop that reads a stream of values that way.
- `write(&v) -> Vec<u8>`, `write_into(&v, &mut Vec<u8>)`, `write_to(&v, impl io::Write)`, and `encoded_len(&v)`.
- What is read borrows from the input: `Integer`, `OctetString`, `BitString`, `Oid`, `UtcTime`, `GeneralizedTime`, `SetOf` and the string types (`Utf8String`, `PrintableString`, `Ia5String`, and the rest, each held to its alphabet). `Raw` is one value whole, as `ANY`; `Value` is any value as a tree.
- `x509` reads a `Certificate` borrowed and writes it back to its bytes, and `x509::pem` goes between DER and PEM.

Constructed values nest 512 deep by default. A length or a tag number not written the shortest way is refused, so BER that is not DER is refused. A field written with its `DEFAULT` value is refused (X.690 §11.5), and a `SET OF` whose elements are not in the order of their bytes (§11.6). Not here: checking a signature or a chain, BER, and the X.509 extensions other than `basicConstraints`, `keyUsage` and `subjectAltName` decoded (each is its bytes, `Extension::value_as` reads one as a type).

## Derive

A struct is a `SEQUENCE` of its fields in order, an enum a `CHOICE`, an `Option` `OPTIONAL`. DER's own keys, in `#[der(...)]`:

- `explicit = n` on a field or variant: `[n] EXPLICIT`, a tag around the value.
- `implicit = n` on a field or variant: `[n] IMPLICIT`, a tag in place of the value's own.
- `oid = "1.2.840.10045.2.1"` on a variant: a choice by object identifier, as an `AlgorithmIdentifier` is.

Of the shared keys DER reads only `default` on a field (`DEFAULT`); see [docs/derive.md](../../docs/derive.md#der-and-protobuf). An `OPTIONAL` or `DEFAULT` field, or a variant, under a tag of one after it is refused at compile time, since it would read that one's value; the tags are each type's own, `At::FIRST`, however it is spelled. `oid!("1.2.840.113549.1.1.11")` is an identifier made at compile time.

## Example

```rust
use parso_der::{Prefix, ReadDer, WriteDer};

// Point ::= SEQUENCE { x INTEGER, y INTEGER, label [0] IMPLICIT UTF8String OPTIONAL }
#[derive(ReadDer, WriteDer, Debug, PartialEq)]
struct Point<'a> {
    x: i64,
    y: i64,
    #[der(implicit = 0)]
    label: Option<&'a str>,
}

fn main() -> Result<(), parso_der::Error> {
    let p = Point { x: 1, y: -2, label: Some("a") };
    let bytes = parso_der::write(&p)?;
    assert_eq!(bytes, [0x30, 0x09, 0x02, 0x01, 0x01, 0x02, 0x01, 0xFE, 0x80, 0x01, b'a']);
    assert_eq!(parso_der::read::<Point>(&bytes)?, p);
    assert!(matches!(parso_der::read_prefix::<Point>(&bytes[..4])?, Prefix::Needed(11)));
    Ok(())
}
```

## Testing

- `tests/der.rs`: the readers and writers against the `der` crate: the same bytes out, the same values in, the same refusals, with property tests.
- `tests/derive.rs`, `tests/rules.rs`: the derives against `der`'s derives of the same shapes; `DEFAULT`, `SET OF` order and choices by identifier beside `der`.
- `tests/x509.rs`: `x509` against `x509-cert` field by field, over the system's trust store (`/etc/ssl/cert.pem`) where there is one and the test's own certificate, and PEM against `pem-rfc7468`.
- `tools/plan-lab/src/bin/der.rs` reads each certificate of a PEM file both ways and writes it back to its bytes before measuring against `der` and `x509-cert`.
