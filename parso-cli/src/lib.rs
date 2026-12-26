//! `parso`, a command over a parser described in a file, the text
//! `parso::dsl::text::parser` reads and `parser!(file = …)` takes:
//!
//! ```text
//! parso check  lang.parso                    the description built, or why not
//! parso report lang.parso                    what it costs: automata, tables, conflicts
//! parso ebnf   lang.parso                    its grammar for a person
//! parso parse  lang.parso input [--spans]    the tree of the input, as S-expressions
//! ```
//!
//! An input of `-` is read from standard input. A refusal, of the
//! description or of the input, is drawn over its text by
//! `parso::diagnostic::render` on standard error, and the command exits
//! with 1; a use that is wrong exits with 2. Colour is on where standard
//! error is a terminal and `NO_COLOR` is not set.
//!
//! [`run`] is the command with its outputs as strings, for tests.

#![forbid(unsafe_code)]

use parso_core::diagnostic::{self, Config};
use parso_dsl::handle::Handle;
use parso_dsl::parser::Parser;
use parso_dsl::{ebnf, report, text};

pub const USAGE: &str = "\
usage: parso check  <lang.parso>
       parso report <lang.parso>
       parso ebnf   <lang.parso>
       parso parse  <lang.parso> <input | -> [--spans]
";

/// What a run said and how it ended.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub stdout: String,
    pub stderr: String,
    pub code: Exit,
}

/// How a run ended: its exit code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Exit {
    #[default]
    Done = 0,
    /// The description or the input refused.
    Refused = 1,
    /// Not understood, or a file not read.
    Usage = 2,
}

/// What a run is asked to do.
enum Command<'a> {
    Check,
    Report,
    Ebnf,
    Parse { input: &'a str, spans: bool },
}

/// Where a run reads its files from and how it draws.
pub struct Env<'a> {
    /// A file's text by its path; `-` is standard input.
    pub read: &'a dyn Fn(&str) -> std::io::Result<Vec<u8>>,
    pub config: Config,
}

/// The command `args` ask for and the description's file; `None` for
/// help, an error for a use that is wrong.
fn command(args: &[String]) -> Result<Option<(Command<'_>, &str)>, String> {
    let (flags, words): (Vec<&str>, Vec<&str>) = args.iter().map(String::as_str).partition(|arg| arg.starts_with("--"));
    let spans = flags.contains(&"--spans");
    if let Some(flag) = flags.iter().find(|flag| **flag != "--spans" && **flag != "--help") {
        return Err(format!("unknown flag `{flag}`"));
    }
    if flags.contains(&"--help") || words.first() == Some(&"help") {
        return Ok(None);
    }
    let command = match words[..] {
        ["check", file] => (Command::Check, file),
        ["report", file] => (Command::Report, file),
        ["ebnf", file] => (Command::Ebnf, file),
        ["parse", file, input] => (Command::Parse { input, spans }, file),
        [] => return Err("no command".into()),
        [command, ..] if !matches!(command, "check" | "report" | "ebnf" | "parse") => return Err(format!("unknown command `{command}`")),
        _ => return Err("wrong number of arguments".into()),
    };
    if spans && !matches!(command.0, Command::Parse { .. }) {
        return Err("`--spans` is of `parse`".into());
    }
    Ok(Some(command))
}

/// The command over `args`, the words after the program's name.
pub fn run(args: &[String], env: &Env<'_>) -> Outcome {
    let mut out = Outcome::default();
    let (command, file) = match command(args) {
        Ok(Some(command)) => command,
        Ok(None) => {
            out.stdout.push_str(USAGE);
            return out;
        }
        Err(why) => return usage(out, &why),
    };
    let src = match read_text(env, file) {
        Ok(src) => src,
        Err(e) => return failed(out, &e),
    };
    let parser = match text::parser(&src) {
        Ok(parser) => parser,
        Err(e) => return refused(out, e.render(&src, file, &env.config)),
    };
    match command {
        Command::Ebnf => out.stdout.push_str(&ebnf::parser(&parser)),
        Command::Report => match report::parser(&parser) {
            Ok(report) => out.stdout.push_str(&report.to_string()),
            Err(e) => return refused(out, e.render(&src, file, &env.config)),
        },
        Command::Check | Command::Parse { .. } => {
            let handle = match Handle::build(&parser) {
                Ok(handle) => handle,
                Err(e) => return refused(out, e.render(&src, file, &env.config)),
            };
            match command {
                Command::Parse { input, spans } => return parse(out, env, &handle, input, spans),
                _ => out.stdout.push_str(&checked(file, &parser, &handle)),
            }
        }
    }
    out
}

/// What `check` says of a description built.
fn checked(file: &str, parser: &Parser, handle: &Handle) -> String {
    let rules = parser.grammar.rules.len();
    format!("{file}: `{}` is built: {} tokens, {rules} rules\n", parser.grammar.name, handle.kinds().len())
}

fn parse(mut out: Outcome, env: &Env<'_>, handle: &Handle, input: &str, spans: bool) -> Outcome {
    let bytes = match (env.read)(input) {
        Ok(bytes) => bytes,
        Err(e) => return failed(out, &format!("cannot read `{input}`: {e}")),
    };
    let name = if input == "-" { "<stdin>" } else { input };
    match handle.parse_bytes(&bytes) {
        Ok(tree) => out.stdout.push_str(&tree.sexpr(&bytes, spans)),
        Err(e) => {
            out.stderr.push_str(&diagnostic::render_bytes(&e, &bytes, name, &env.config));
            out.code = Exit::Refused;
        }
    }
    out
}

fn read_text(env: &Env<'_>, path: &str) -> Result<String, String> {
    let bytes = (env.read)(path).map_err(|e| format!("cannot read `{path}`: {e}"))?;
    String::from_utf8(bytes).map_err(|e| format!("`{path}` is no UTF-8: at byte {}", e.utf8_error().valid_up_to()))
}

fn refused(mut out: Outcome, drawn: String) -> Outcome {
    out.stderr.push_str(&drawn);
    if !drawn.ends_with('\n') {
        out.stderr.push('\n');
    }
    out.code = Exit::Refused;
    out
}

/// A use that is wrong or a file not read, said.
fn failed(mut out: Outcome, message: &str) -> Outcome {
    out.stderr.push_str(&format!("parso: {message}\n"));
    out.code = Exit::Usage;
    out
}

fn usage(out: Outcome, why: &str) -> Outcome {
    let mut out = failed(out, why);
    out.stderr.push_str(USAGE);
    out
}
