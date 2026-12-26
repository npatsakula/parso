//! Documentation anchors for the `lexer!`, `grammar!`, and `parser!` DSL.
//!
//! Proc-macros reference these unit structs with the input keyword's `Span`
//! inside a hidden `const _: () = { ... };` block so rust-analyzer provides
//! hover docs and distinct semantic highlighting for DSL keywords without
//! changing runtime code.

#![allow(non_camel_case_types, non_upper_case_globals)]

// ---------------------------------------------------------------------
// Text and shared lexer keywords

/// Whitespace skipped between tokens (required at the top level of text lexers).
///
/// Example:
/// ```text
/// ws = [' ' '\t' '\n'];
/// ```
///
/// In raw modes (`mode name { ... }`), `ws` may be omitted so layout bytes are
/// preserved verbatim or matched by explicit tokens.
pub struct ws;

/// Removes every single-text token (like `"let"` or `"if"`) from all other
/// tokens' languages automatically, so keywords never collide with identifiers.
///
/// Example:
/// ```text
/// keywords;
/// Let = "let";
/// Ident = ['a'..='z']+;
/// ```
pub struct keywords;

/// Declares a line or block comment ignored between tokens.
///
/// Examples:
/// ```text
/// comment "#";          // line comment to '\n'
/// comment "/*" "*/";    // block comment, non-nested
/// ```
pub struct comment;

/// Declares a named lexer mode with its own token set and optional `ws`.
///
/// Tokens transition between modes using `=> push name`, `=> goto name`, or
/// `=> pop`. Rules inside `parser!` refer to mode-local tokens as `mode:Token`.
///
/// Example:
/// ```text
/// mode string {
///     Chars = [^'"']+;
///     End = '"' => pop;
/// }
/// ```
pub struct mode;

/// Pushes a lexer mode onto the mode stack after matching this token.
///
/// Example:
/// ```text
/// Quote = '"' => push string;
/// ```
pub struct push;

/// Pops the current lexer mode from the mode stack after matching this token.
///
/// Example:
/// ```text
/// End = '"' => pop;
/// ```
pub struct pop;

/// Replaces the top lexer mode on the mode stack with another mode.
///
/// Example:
/// ```text
/// Arrow = "=>" => goto expr;
/// ```
pub struct goto;

/// Matches any single byte in a byte lexer (`lexer! { bytes Name { ... } }`).
///
/// Example:
/// ```text
/// AnyByte = 0x01 any;
/// ```
pub struct any;

// ---------------------------------------------------------------------
// Byte / counted lexer keywords

/// Declares a binary byte lexer (`bytes Name { ... }`), or marks a token whose
/// header is followed by a counted byte payload (`bytes(count)`).
///
/// Examples:
/// ```text
/// pub bytes Frames {
///     Text = 0xD9 bytes(u8);
/// }
/// ```
pub struct bytes;

/// Marks a binary token as a container holding `count` child items.
///
/// Example:
/// ```text
/// List = [0x90..=0x9F] items(tag & 0x0F);
/// end End;
/// ```
pub struct items;

/// Marks a binary token as a length-delimited container spanning `count` bytes.
///
/// Example:
/// ```text
/// Doc = extent(u32le - 4);
/// end End;
/// ```
pub struct extent;

/// Declares the synthetic closing token emitted when a counted binary container
/// finishes (or with a literal byte when closing an uncounted container).
///
/// Example:
/// ```text
/// end End;
/// ```
pub struct end;

/// Declares the top-level framing container of a byte lexer (an `extent(...)`
/// token wrapping the entire document).
///
/// Example:
/// ```text
/// top Doc = extent(u32le - 4);
/// ```
pub struct top;

/// References the first byte of a binary token header inside a count expression,
/// masked with `&`.
///
/// Example:
/// ```text
/// List = [0x90..=0x9F] items(tag & 0x0F);
/// ```
pub struct tag;

/// Reads a count field from the bytes already matched as part of the header,
/// instead of appending extra field bytes to the header.
///
/// Example:
/// ```text
/// Len = 0x30 [0x00..=0x7F] extent(last);
/// ```
pub struct last;

/// Reads an unsigned LEB128 varint count at the end of a binary token header.
///
/// Example:
/// ```text
/// Bytes = 0x0A bytes(varint);
/// ```
pub struct varint;

/// Reads an unsigned 8-bit integer count at the end of a binary token header.
pub struct u8;
/// Reads an unsigned 16-bit big-endian count at the end of a binary token header.
pub struct u16;
/// Reads an unsigned 24-bit big-endian count at the end of a binary token header.
pub struct u24;
/// Reads an unsigned 32-bit big-endian count at the end of a binary token header.
pub struct u32;
/// Reads an unsigned 40-bit big-endian count at the end of a binary token header.
pub struct u40;
/// Reads an unsigned 48-bit big-endian count at the end of a binary token header.
pub struct u48;
/// Reads an unsigned 56-bit big-endian count at the end of a binary token header.
pub struct u56;
/// Reads an unsigned 64-bit big-endian count at the end of a binary token header.
pub struct u64;
/// Reads an unsigned 16-bit little-endian count at the end of a binary token header.
pub struct u16le;
/// Reads an unsigned 24-bit little-endian count at the end of a binary token header.
pub struct u24le;
/// Reads an unsigned 32-bit little-endian count at the end of a binary token header.
pub struct u32le;
/// Reads an unsigned 40-bit little-endian count at the end of a binary token header.
pub struct u40le;
/// Reads an unsigned 48-bit little-endian count at the end of a binary token header.
pub struct u48le;
/// Reads an unsigned 56-bit little-endian count at the end of a binary token header.
pub struct u56le;
/// Reads an unsigned 64-bit little-endian count at the end of a binary token header.
pub struct u64le;

// ---------------------------------------------------------------------
// Grammar and parser keywords

/// Names the `lexer!` module whose tokens a standalone `grammar!` parses.
///
/// Example:
/// ```text
/// tokens words;
/// ```
pub struct tokens;

/// Declares the start rule of a grammar or parser.
///
/// Example:
/// ```text
/// start expr;
/// ```
pub struct start;

/// Declares a context-free grammar rule with optional precedence tiers and
/// labelled alternatives.
///
/// Example:
/// ```text
/// rule expr {
///     left { expr "+" expr = "add" }
///     Num = "num",
/// }
/// ```
pub struct rule;

/// Gives a terminal character or token a human-readable phrase used in syntax
/// error messages.
///
/// Example:
/// ```text
/// label Num = "a number";
/// label '+' = "a plus sign";
/// ```
pub struct label;

/// Maps an exact character terminal in a standalone `grammar!` to a token
/// variant from the paired `lexer!`.
///
/// Example:
/// ```text
/// terminal '+' = Plus;
/// ```
pub struct terminal;

/// Marks a token as trivia (like comments) so the lexer produces it for lossless
/// trees while grammar rules do not see it.
///
/// Example:
/// ```text
/// ignore Note;
/// ignore Note = "/*" [^'*']* "*/";
/// ```
pub struct ignore;

/// Left-associative precedence tier inside a `rule` (listed loosest to tightest).
///
/// Example:
/// ```text
/// left { expr "+" expr = "add", expr "-" expr = "sub" }
/// ```
pub struct left;

/// Right-associative precedence tier inside a `rule` (listed loosest to tightest).
///
/// Example:
/// ```text
/// right { expr "^" expr = "pow" }
/// ```
pub struct right;

/// Non-associative precedence tier inside a `rule` (chaining operators at this
/// tier is a syntax error).
///
/// Example:
/// ```text
/// none { expr "==" expr = "eq" }
/// ```
pub struct none;

/// Zero or more items separated by a delimiter (`sep(item, ",")`).
pub struct sep;

/// One or more items separated by a delimiter (`sep1(item, ",")`).
pub struct sep1;

/// Generates typed AST types (`ast::*`) and `parse`. Always enabled in
/// `parser!` unless `no_ast;` is given; use `ast spans;` to attach byte spans
/// to every node.
pub struct ast;

/// Modifier for `ast spans;` attaching a byte `Span` to every generated AST node.
pub struct spans;

/// Disables typed AST generation in `parser!`, keeping only the recognizer /
/// tape / semantics outputs you request.
pub struct no_ast;

/// Generates a `semantics` module with a `Semantics` trait (one associated type
/// per rule and one method per production/action) for single-pass parsing.
pub struct semantics;

/// Declares production labels where a streaming `semantics::Parser` yields
/// partial output.
///
/// Example:
/// ```text
/// output doc_item;
/// ```
pub struct output;

/// Marks a structural rule omitted from the generated `Semantics` trait (no
/// associated type, trait methods, or nesting bump).
///
/// Example:
/// ```text
/// silent ws_seq;
/// silent rule tail { ... }
/// ```
pub struct silent;

/// Generates a top-down fast recognizer (`skip_<rule>`) for a rule decided by
/// one token of lookahead.
///
/// Example:
/// ```text
/// skip value;
/// skip rule value { ... }
/// ```
pub struct skip;

/// Generates a single-token production chooser (`choose_<rule>`) for a rule
/// decided by one token of lookahead.
///
/// Example:
/// ```text
/// choose value;
/// choose rule value { ... }
/// ```
pub struct choose;

/// Generates typed step-by-step reader positions (`steps::*`) for driving a
/// grammar manually with one token of lookahead.
pub struct steps;

/// Generates a pull-based `Reader` cursor for hand-written typed readers over
/// this grammar.
pub struct reader;

/// Emits LR(1) tables as data rather than direct-coded `match` arms.
pub struct tables;

/// Configures the maximum nesting depth allowed while parsing (`nesting 128;`
/// or `nesting unlimited;`). Default is 512.
pub struct nesting;

/// Disables the parser nesting depth limit when used with `nesting unlimited;`.
pub struct unlimited;

/// Emits a `Lang` byte-automaton describing the parser's text language (when
/// representable as a regular language or safe superset).
pub struct lang;

/// Loads the lexer, grammar, or parser description from an external `.parso`
/// file relative to `CARGO_MANIFEST_DIR`.
///
/// Example:
/// ```text
/// parso::parser!(pub file = "src/lang.parso");
/// ```
pub struct file;
