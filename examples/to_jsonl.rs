//! Convert line-oriented records to JSONL using a runtime Parso grammar
//! (Cranelift-backed when available) and a JSON field projection.
//!
//! ```text
//! cargo run --release --features jit,json --example to_jsonl -- \
//!     examples/to_jsonl/access.parso \
//!     examples/to_jsonl/projection.json \
//!     examples/to_jsonl/access.log
//!
//! # Or read from stdin (omit the third argument or pass `-`):
//! cargo run --release --features jit,json --example to_jsonl -- \
//!     examples/to_jsonl/access.parso \
//!     examples/to_jsonl/projection.json < examples/to_jsonl/access.log
//! ```
//!
//! Exit status:
//! - `0`: all input lines converted cleanly.
//! - `1`: one or more input lines failed to parse or convert (valid lines
//!   were still emitted to stdout, diagnostics written to stderr).
//! - `2`: CLI usage, I/O, grammar, or projection error.

use parso::dsl::handle::{Handle, Tree};
use parso::dsl::text;
use parso::jit::Cranelift;
use parso::json::{self, NumText, ReadJson, Value};
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

#[derive(ReadJson, Debug)]
#[parso(deny_unknown)]
struct ProjectionFile {
    fields: Vec<FieldSpec>,
}

#[derive(ReadJson, Debug)]
#[parso(deny_unknown)]
struct FieldSpec {
    name: String,
    token: String,
    occurrence: Option<usize>,
    #[parso(name = "type")]
    kind: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldType {
    String,
    Integer,
    Number,
    Boolean,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: String,
    token: String,
    occurrence: usize,
    kind: FieldType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Projection {
    fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BoundField {
    name: String,
    token: String,
    kind_id: u32,
    occurrence: usize,
    kind: FieldType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BoundProjection {
    fields: Vec<BoundField>,
}

impl Projection {
    fn parse(src: &str) -> Result<Self, String> {
        let raw: ProjectionFile = json::read(src).map_err(|e| format!("invalid projection JSON: {e}"))?;
        let mut seen = HashSet::with_capacity(raw.fields.len());
        let mut fields = Vec::with_capacity(raw.fields.len());
        for spec in raw.fields {
            if spec.name.is_empty() {
                return Err("projection field `name` must not be empty".into());
            }
            if !seen.insert(spec.name.clone()) {
                return Err(format!("duplicate projection field `{}`", spec.name));
            }
            if spec.token.is_empty() {
                return Err(format!("projection field `{}` has an empty `token`", spec.name));
            }
            let kind = match spec.kind.as_deref() {
                None | Some("string") => FieldType::String,
                Some("integer") => FieldType::Integer,
                Some("number") => FieldType::Number,
                Some("boolean") => FieldType::Boolean,
                Some(other) => {
                    return Err(format!(
                        "projection field `{}` has unknown type `{other}` (expected string, integer, number, or boolean)",
                        spec.name
                    ));
                }
            };
            fields.push(Field {
                name: spec.name,
                token: spec.token,
                occurrence: spec.occurrence.unwrap_or(0),
                kind,
            });
        }
        Ok(Self { fields })
    }

    fn bind(self, handle: &Handle) -> Result<BoundProjection, String> {
        let kinds = handle.kinds();
        let mut fields = Vec::with_capacity(self.fields.len());
        for field in self.fields {
            let Some(kind_id) = kinds.iter().position(|kind| kind == &field.token) else {
                return Err(format!(
                    "projection field `{}` names token `{}`, which the grammar does not define",
                    field.name, field.token
                ));
            };
            fields.push(BoundField {
                name: field.name,
                token: field.token,
                kind_id: kind_id as u32,
                occurrence: field.occurrence,
                kind: field.kind,
            });
        }
        Ok(BoundProjection { fields })
    }
}

fn build_handle(grammar_src: &str, grammar_name: &str) -> Result<Handle, String> {
    let config = parso::diagnostic::Config::default();
    let parser = text::parser(grammar_src)
        .map_err(|e| format!("invalid grammar:\n{}", e.render(grammar_src, grammar_name, &config)))?;
    let handle = Handle::build(&parser)
        .map_err(|e| format!("invalid grammar:\n{}", e.render(grammar_src, grammar_name, &config)))?;
    Ok(handle.with_backend(Arc::new(Cranelift::new())))
}

fn project_line<'a>(tree: &Tree<'_>, line: &'a str, projection: &'a BoundProjection) -> Result<Value<'a>, String> {
    let scan = tree.tokens();
    let mut entries = Vec::with_capacity(projection.fields.len());

    for field in &projection.fields {
        let mut seen = 0usize;
        let mut matched = None;
        for (idx, &kind) in scan.kinds.iter().enumerate() {
            if kind == field.kind_id {
                if seen == field.occurrence {
                    matched = Some(idx);
                    break;
                }
                seen += 1;
            }
        }

        let Some(token_idx) = matched else {
            return Err(format!(
                "missing token `{}` (occurrence {}) for field `{}`",
                field.token, field.occurrence, field.name
            ));
        };

        let (from, to) = scan.spans[token_idx];
        let text = line.get(from as usize..to as usize).ok_or_else(|| {
            format!("token `{}` span {from}..{to} is out of bounds for field `{}`", field.token, field.name)
        })?;

        let value = convert_value(text, field.kind, &field.name)?;
        entries.push((Cow::Borrowed(field.name.as_str()), value));
    }

    Ok(Value::Object(entries))
}

fn convert_value<'a>(text: &'a str, kind: FieldType, field_name: &str) -> Result<Value<'a>, String> {
    match kind {
        FieldType::String => Ok(Value::String(Cow::Borrowed(text))),
        FieldType::Integer => {
            if text.contains(['.', 'e', 'E']) {
                return Err(format!("field `{field_name}`: invalid integer `{text}`"));
            }
            let num = NumText::new(text)
                .ok_or_else(|| format!("field `{field_name}`: invalid integer `{text}`"))?;
            let _: i64 = text
                .parse()
                .map_err(|_| format!("field `{field_name}`: invalid integer `{text}`"))?;
            Ok(Value::Number(num))
        }
        FieldType::Number => {
            let num = NumText::new(text)
                .ok_or_else(|| format!("field `{field_name}`: invalid JSON number `{text}`"))?;
            Ok(Value::Number(num))
        }
        FieldType::Boolean => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(format!("field `{field_name}`: invalid boolean `{text}` (expected `true` or `false`)")),
        },
    }
}

fn convert_lines<R: BufRead, W: Write, E: Write>(
    handle: &Handle,
    projection: &BoundProjection,
    mut reader: R,
    mut out: W,
    mut err: E,
) -> io::Result<usize> {
    let mut errors = 0usize;
    let mut line = String::new();
    let mut line_no = 0usize;
    let mut json_buf = String::new();

    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        line_no += 1;
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        match handle.parse(&line) {
            Ok(tree) => match project_line(&tree, &line, projection) {
                Ok(value) => {
                    json_buf.clear();
                    if let Err(e) = json::write_into(&value, &mut json_buf) {
                        writeln!(err, "line {line_no}: JSON write error: {e}")?;
                        errors += 1;
                        continue;
                    }
                    out.write_all(json_buf.as_bytes())?;
                    out.write_all(b"\n")?;
                }
                Err(msg) => {
                    writeln!(err, "line {line_no}: {msg}")?;
                    errors += 1;
                }
            },
            Err(e) => {
                writeln!(err, "line {line_no}: parse error:\n{}", e.render(line.as_bytes()))?;
                errors += 1;
            }
        }
    }

    out.flush()?;
    Ok(errors)
}

fn run(grammar_path: &Path, projection_path: &Path, input_path: Option<&Path>) -> Result<usize, String> {
    let grammar_src = std::fs::read_to_string(grammar_path)
        .map_err(|e| format!("failed to read grammar `{}`: {e}", grammar_path.display()))?;
    let projection_src = std::fs::read_to_string(projection_path)
        .map_err(|e| format!("failed to read projection `{}`: {e}", projection_path.display()))?;

    let projection = Projection::parse(&projection_src)?;
    let grammar_name = grammar_path.display().to_string();
    let handle = build_handle(&grammar_src, &grammar_name)?;
    let projection = projection.bind(&handle)?;
    if let Some(why) = handle.declined() {
        eprintln!("note: JIT declined, using interpreter ({why})");
    }

    let stdout = io::stdout();
    let stderr = io::stderr();
    let out = BufWriter::new(stdout.lock());
    let err = stderr.lock();
    match input_path {
        None => convert_lines(&handle, &projection, io::stdin().lock(), out, err),
        Some(p) if p == Path::new("-") => convert_lines(&handle, &projection, io::stdin().lock(), out, err),
        Some(p) => {
            let input_file = File::open(p)
                .map_err(|e| format!("failed to open input `{}`: {e}", p.display()))?;
            convert_lines(&handle, &projection, BufReader::new(input_file), out, err)
        }
    }
    .map_err(|e| format!("I/O error: {e}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let input_path = match args.len() {
        2 => None,
        3 => Some(Path::new(&args[2])),
        _ => {
            eprintln!("usage: to_jsonl <grammar.parso> <projection.json> [input.log|-]");
            return ExitCode::from(2);
        }
    };

    match run(Path::new(&args[0]), Path::new(&args[1]), input_path) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_GRAMMAR: &str = include_str!("to_jsonl/access.parso");
    const SAMPLE_PROJECTION: &str = include_str!("to_jsonl/projection.json");
    const SAMPLE_LOG: &str = include_str!("to_jsonl/access.log");

    #[test]
    fn converts_sample_files() {
        let handle = build_handle(SAMPLE_GRAMMAR, "access.parso").expect("sample grammar builds");
        assert_eq!(
            handle.declined().is_none(),
            parso::jit::SUPPORTED,
            "unexpected Cranelift JIT status: {:?}",
            handle.declined()
        );
        let projection = Projection::parse(SAMPLE_PROJECTION)
            .expect("sample projection parses")
            .bind(&handle)
            .expect("sample projection binds");
        let mut out = Vec::new();
        let mut err = Vec::new();

        let errors = convert_lines(&handle, &projection, SAMPLE_LOG.as_bytes(), &mut out, &mut err).unwrap();
        assert_eq!(errors, 0);
        assert!(err.is_empty());

        let expected = vec![
            r#"{"client":"10.0.0.1","method":"GET","path":"/index.html","status":200,"bytes":1024,"latency_ms":1.25,"cached":true}"#,
            r#"{"client":"10.0.0.2","method":"POST","path":"/api/v1/items","status":201,"bytes":384,"latency_ms":14.5,"cached":false}"#,
            r#"{"client":"192.168.1.42","method":"DELETE","path":"/api/v1/items/7","status":204,"bytes":0,"latency_ms":3.75,"cached":false}"#,
        ];
        let lines: Vec<&str> = std::str::from_utf8(&out).unwrap().lines().collect();
        assert_eq!(lines, expected);

        let crlf_log = SAMPLE_LOG.replace('\n', "\r\n");
        let mut crlf_out = Vec::new();
        let mut crlf_err = Vec::new();
        let crlf_errors = convert_lines(&handle, &projection, crlf_log.as_bytes(), &mut crlf_out, &mut crlf_err).unwrap();
        assert_eq!(crlf_errors, 0);
        assert!(crlf_err.is_empty());
        let crlf_lines: Vec<&str> = std::str::from_utf8(&crlf_out).unwrap().lines().collect();
        assert_eq!(crlf_lines, expected);
    }

    #[test]
    fn continues_past_malformed_lines() {
        let handle = build_handle(SAMPLE_GRAMMAR, "access.parso").unwrap();
        let projection = Projection::parse(SAMPLE_PROJECTION).unwrap().bind(&handle).unwrap();
        let input = concat!(
            "10.0.0.1 GET /ok 200 10 0.5 true\n",
            "not a valid record\n",
            "10.0.0.2 POST /next 201 20 1.5 false\n",
        );

        let mut out = Vec::new();
        let mut err = Vec::new();
        let errors = convert_lines(&handle, &projection, input.as_bytes(), &mut out, &mut err).unwrap();

        assert_eq!(errors, 1);
        let out_lines: Vec<&str> = std::str::from_utf8(&out).unwrap().lines().collect();
        assert_eq!(out_lines.len(), 2);
        let err_text = std::str::from_utf8(&err).unwrap();
        assert!(err_text.contains("line 2: parse error:"), "stderr was: {err_text}");
    }

    #[test]
    fn rejects_malformed_typed_values_without_coercion() {
        let grammar = r#"
            kv {
                ws  = [' '];
                Val = ['a'..='z' 'A'..='Z' '0'..='9' '.' '+' '-']+;
                start row;
                rule row { Val }
            }
        "#;
        let handle = build_handle(grammar, "kv.parso").unwrap();

        let int_proj = Projection::parse(r#"{"fields":[{"name":"n","token":"Val","type":"integer"}]}"#)
            .unwrap()
            .bind(&handle)
            .unwrap();
        let num_proj = Projection::parse(r#"{"fields":[{"name":"n","token":"Val","type":"number"}]}"#)
            .unwrap()
            .bind(&handle)
            .unwrap();
        let bool_proj = Projection::parse(r#"{"fields":[{"name":"b","token":"Val","type":"boolean"}]}"#)
            .unwrap()
            .bind(&handle)
            .unwrap();

        for (good_int, expected) in [("-42", r#"{"n":-42}"#), ("0", r#"{"n":0}"#)] {
            let tree = handle.parse(good_int).unwrap();
            let value = project_line(&tree, good_int, &int_proj).unwrap();
            assert_eq!(json::write(&value).unwrap(), expected);
        }
        for bad_int in ["+1", "01", "-01", "1.5", "1e2", "99999999999999999999999", "abc"] {
            let tree = handle.parse(bad_int).unwrap();
            assert!(project_line(&tree, bad_int, &int_proj).is_err(), "accepted {bad_int}");
        }
        for bad_num in ["01", "1.", ".5", "NaN", "inf", "+1"] {
            let tree = handle.parse(bad_num).unwrap();
            assert!(project_line(&tree, bad_num, &num_proj).is_err(), "accepted {bad_num}");
        }
        for bad_bool in ["1", "0", "True", "yes"] {
            let tree = handle.parse(bad_bool).unwrap();
            assert!(project_line(&tree, bad_bool, &bool_proj).is_err(), "accepted {bad_bool}");
        }
    }

    #[test]
    fn numbers_are_not_limited_to_f64() {
        let grammar = r#"
            numbers {
                ws  = [' '];
                Num = ['0'..='9' 'e' '+' '-']+;
                start row;
                rule row { Num }
            }
        "#;
        let handle = build_handle(grammar, "numbers.parso").unwrap();
        let projection = Projection::parse(r#"{"fields":[{"name":"n","token":"Num","type":"number"}]}"#)
            .unwrap()
            .bind(&handle)
            .unwrap();
        let tree = handle.parse("1e400").unwrap();
        let value = project_line(&tree, "1e400", &projection).unwrap();
        assert_eq!(json::write(&value).unwrap(), r#"{"n":1e400}"#);
    }

    #[test]
    fn reports_missing_token_occurrence() {
        let handle = build_handle(SAMPLE_GRAMMAR, "access.parso").unwrap();
        let projection = Projection::parse(
            r#"{"fields":[{"name":"third_int","token":"Int","occurrence":2,"type":"integer"}]}"#,
        )
        .unwrap()
        .bind(&handle)
        .unwrap();
        let line = "10.0.0.1 GET /index.html 200 1024 1.25 true";
        let tree = handle.parse(line).unwrap();
        let err = project_line(&tree, line, &projection).unwrap_err();
        assert!(err.contains("missing token `Int` (occurrence 2)"), "err was: {err}");
    }

    #[test]
    fn validates_projection_errors() {
        assert!(Projection::parse(r#"{"fields":[{"name":"a","token":"X","type":"date"}]}"#).is_err());
        assert!(Projection::parse(
            r#"{"fields":[{"name":"a","token":"X"},{"name":"a","token":"Y"}]}"#
        )
        .is_err());
        assert!(Projection::parse(r#"{"fields":[{"name":"a","token":"Int","occurence":1}]}"#).is_err());
        assert!(Projection::parse(r#"{"fields":[],"extra":true}"#).is_err());
        assert!(Projection::parse(r#"not json"#).is_err());

        let handle = build_handle(SAMPLE_GRAMMAR, "access.parso").unwrap();
        let projection = Projection::parse(r#"{"fields":[{"name":"x","token":"Missing"}]}"#).unwrap();
        assert!(projection.bind(&handle).is_err());
    }

    #[test]
    fn escapes_strings_and_supports_empty_projection() {
        let grammar = r#"
            text {
                ws  = [' '];
                Val = ['a'..='z' '"' '\\' ':']+;
                start row;
                rule row { Val }
            }
        "#;
        let handle = build_handle(grammar, "text.parso").unwrap();

        let str_proj = Projection::parse(r#"{"fields":[{"name":"msg","token":"Val"}]}"#)
            .unwrap()
            .bind(&handle)
            .unwrap();
        let line = r#"a:"b\c""#;
        let tree = handle.parse(line).unwrap();
        let value = project_line(&tree, line, &str_proj).unwrap();
        assert_eq!(json::write(&value).unwrap(), r#"{"msg":"a:\"b\\c\""}"#);

        let empty_proj = Projection::parse(r#"{"fields":[]}"#)
            .unwrap()
            .bind(&handle)
            .unwrap();
        let empty_value = project_line(&tree, line, &empty_proj).unwrap();
        assert_eq!(json::write(&empty_value).unwrap(), "{}");
    }
}
