//! `lexer!` over bytes: `pub bytes Name { … }`.
//!
//! A byte lexer has no whitespace and its tokens abut, so it is a
//! [`parso_core::counted::CountedLexer`]: a token is one or more forms,
//! `|` between them, each a header and optionally what follows it,
//!
//! ```text
//! Nil   = 0xC0;
//! Int   = [0x00..=0x7F] | 0xCC any | 0xCD any{2};
//! Str   = [0xA0..=0xBF] bytes(tag & 0x1F) | 0xD9 bytes(u8) | 0xDA bytes(u16);
//! Array = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16);
//! Map   = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16);
//! Ext   = 0xC7 bytes(u8 + 1);
//! end End;
//! ```
//!
//! `bytes(n)` is that many bytes more in the token, `items(n)` that many
//! tokens after it and then the `end` token, `extent(n)` tokens for that
//! many bytes and then the `end` token. `n` is the header's first byte
//! under a mask, `tag & m`, or a field that the header then ends with,
//! big-endian `u8`, `u16`, `u24`, `u32` … `u64`, little-endian `u16le` …
//! `u64le`, or `varint`, times a constant and plus or minus one; or a
//! constant alone, `items(1)` for a tag and the one value it is of.
//!
//! `let name = [^0x00]* 0x00;` names a part of a token, which a later
//! line says by the name; it is no token.
//!
//! `top Doc = extent(u32le - 4);` is the token that stands outside
//! every container, where the others stand inside one: a document that
//! is a length under no tag, and then its elements.
//!
//! A container that says no count is `items(..)`, and is closed by the
//! end token's own bytes, `end End = 0xFF;`: the end token is then those
//! bytes there and no bytes where a count ran out.
//!
//! The checks are the counted lexer's and run here, so a lexer that is
//! not a prefix code doesn't compile. Where a first byte settles each
//! header the scanner is one table by that byte; otherwise it is the
//! headers' automaton, its tables written out. Nothing is built at run time.

use proc_macro2::{TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::Ident;

use crate::Refused;
use crate::abi::kind_abi;
use crate::lexer::LexerOut;
use crate::spans::Spans;
use parso_core::counted::{Then, Written};
use parso_dsl::bytes::LoweredForm;

/// Whether the macro's input is `[pub] bytes Name { … }`.
pub(crate) fn is_byte_lexer(input: &TokenStream2) -> bool {
    let tokens: Vec<TokenTree> = input.clone().into_iter().collect();
    tokens.windows(3).any(|w| {
        matches!(&w[0], TokenTree::Ident(i) if i == "bytes")
            && matches!(&w[1], TokenTree::Ident(_))
            && matches!(&w[2], TokenTree::Group(g) if g.delimiter() == proc_macro2::Delimiter::Brace)
    })
}

/// The forms of the tokens as the engine is built from them
/// (`parso_dsl::bytes::LoweredForm`): a header and what follows it.
pub(crate) struct ByteLexerInput {
    pub(crate) vis: syn::Visibility,
    pub(crate) name: Ident,
    /// The lexer as `parso-dsl` lowers it, which the checks are run on
    /// and the emission reads of, each token named by where it stood.
    pub(crate) lowered: parso_dsl::bytes::Lowered,
    pub(crate) spans: Spans,
    /// The lexer as it is written, for `DSL`.
    pub(crate) model: parso_dsl::bytes::Lexer,
}

/// A byte lexer as it was read, before anything is made of it.
pub(crate) struct ByteSource {
    pub(crate) vis: syn::Visibility,
    pub(crate) name: Ident,
    pub(crate) model: parso_dsl::bytes::Lexer,
    pub(crate) spans: Spans,
}

impl Parse for ByteLexerInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        ByteSource::read(input.parse()?)?.input()
    }
}

impl ByteSource {
    /// Reads a lexer by `parso_dsl::text`.
    pub(crate) fn read(input: TokenStream2) -> syn::Result<Self> {
        let (_, vis, rest) = crate::head::macro_head(input, false)?;
        let mut spans = Spans::default();
        let model = spans.read(rest, parso_dsl::text::bytes_in)?;
        Ok(ByteSource { vis, name: spans.ident(&model.name, model.pos), model, spans })
    }
}

impl ByteSource {
    /// What the expansion reads, of the lexer lowered.
    pub(crate) fn input(self) -> syn::Result<ByteLexerInput> {
        let ByteSource { vis, name, model, spans } = self;
        let lowered = model.lower().map_err(|e| spans.error(&e))?;
        Ok(ByteLexerInput {
            vis,
            name,
            lowered,
            spans,
            model,
        })
    }
}

/// The tokens, named by where they stood: the emission's read of the
/// lowered lexer's tokens and its end token.
fn tokens(parsed: &ByteLexerInput) -> (Vec<(Ident, Vec<&LoweredForm>)>, Option<Ident>) {
    let tokens = parsed
        .lowered
        .tokens
        .iter()
        .map(|t| (parsed.spans.ident(&t.name, t.pos), t.forms.iter().collect()))
        .collect();
    let end = parsed
        .lowered
        .end
        .as_ref()
        .map(|(name, pos)| parsed.spans.ident(name, *pos));
    (tokens, end)
}

/// The forms in declaration order, with the token each is of.
fn forms(parsed: &ByteLexerInput) -> Vec<(usize, &LoweredForm)> {
    parsed
        .lowered
        .tokens
        .iter()
        .enumerate()
        .flat_map(|(kind, t)| t.forms.iter().map(move |form| (kind, form)))
        .chain(
            parsed
                .lowered
                .close
                .iter()
                .map(|form| (parsed.lowered.tokens.len(), form)),
        )
        .collect()
}

/// A header's function as the place the printed automaton is put: the
/// form and the header's length returned where a header ends, the IR in
/// the function, `IR`, for the error and the states past the budget.
struct HeaderSite<'a> {
    runtime: &'a TokenStream2,
}

impl crate::ir_arms::Site for HeaderSite<'_> {
    fn accept(&self, kind: crate::ir_arms::Kind) -> TokenStream2 {
        let kind = match kind {
            crate::ir_arms::Kind::Is(kind) => {
                let kind = kind as u8;
                quote! { #kind }
            }
            crate::ir_arms::Kind::In(kind, _) | crate::ir_arms::Kind::Any(kind) => kind,
        };
        quote! { return ::core::result::Result::Ok(::core::option::Option::Some((#kind, i - start))); }
    }

    fn refuse(&self) -> TokenStream2 {
        quote! { return ::core::result::Result::Err(IR.refusal(0, bytes, start)); }
    }

    fn resume(&self) -> TokenStream2 {
        let runtime = self.runtime;
        quote! { IR.resume(0, __from, bytes, i, &#runtime::ir::Failed::default()) }
    }

    fn runtime(&self) -> &TokenStream2 {
        self.runtime
    }

    fn text(&self) -> bool {
        false
    }
}

/// Headers that are a prefix code with no way in them walked by a table
/// a byte: a state that is not final is its row's place, a final one
/// the number past the rows plus its kind, no state the last byte.
/// Printed as code instead, they measured faster on one format and
/// slower on another, so they stay a table; `None` for headers that
/// are not so.
fn by_table(a: &parso_core::ir::Automaton) -> Option<TokenStream2> {
    let (states, finals) = (a.states(), a.first_final());
    let kinds = (finals..states).filter_map(|s| a.accepts(s)).max().map_or(0, |most| most + 1);
    if a.start() >= finals || (1..states).any(|s| a.way(s).is_some()) || (1..finals).any(|s| a.accepts(s).is_some()) || finals - 1 + kinds >= 255 {
        return None;
    }
    let (accept, dead) = ((finals - 1) as u8, u8::MAX);
    let renamed = |to: usize| match to {
        0 => dead,
        to if to >= finals => accept + a.accepts(to).expect("a final state accepts") as u8,
        to => (to - 1) as u8,
    };
    let entries: Vec<u8> = (1..finals).flat_map(|s| a.row(s).iter().map(move |&to| renamed(to as usize))).collect();
    let (size, start) = (entries.len(), a.start() - 1);
    Some(quote! {
        static __PARSO_H: [u8; #size] = [#(#entries),*];
        let mut state = #start;
        while let ::core::option::Option::Some(&byte) = bytes.get(i) {
            let entry = __PARSO_H[state * 256 + byte as usize];
            i += 1;
            if entry >= #accept {
                if entry == #dead {
                    break;
                }
                return ::core::result::Result::Ok(::core::option::Option::Some((entry - #accept, i - start)));
            }
            state = usize::from(entry);
        }
        ::core::result::Result::Err(IR.refusal(0, bytes, start))
    })
}

pub(crate) fn expand(parsed: ByteLexerInput, runtime: &TokenStream2) -> Result<LexerOut, Refused> {
    if crate::dump::explaining()
        && let Ok(report) = parso_dsl::report::bytes(&parsed.model)
    {
        eprint!("{report}");
    }
    let ByteLexerInput {
        vis, name, lowered, ..
    } = &parsed;
    let listed = forms(&parsed);
    let lexer = match lowered.checked() {
        Ok(lexer) => lexer,
        Err(e) => return Err(parsed.spans.error(&e).into()),
    };
    // The tokens, named by where they stood, and the end token's name;
    // the top token and the end token's own bytes as the lexer was
    // lowered.
    let (tokens, end) = tokens(&parsed);
    let top = lowered.top.as_ref();

    let module = crate::head::module_ident(name, true)?;
    let counted = quote! { #runtime::counted };
    // A form's header and what follows it, baked: the value each is, as
    // the Rust of it (`Re::bake`, `Then::bake`) — a class one literal
    // however wide.
    let core = runtime.to_string();
    let baked = |form: &LoweredForm| -> (TokenStream2, TokenStream2) {
        (crate::baked(&form.header.re().bake(&core)), crate::baked(&form.then.bake(&core)))
    };
    let variants: Vec<&Ident> = tokens.iter().map(|(v, _)| v).chain(end.iter()).collect();
    let indices: Vec<usize> = (0..variants.len()).collect();
    let markers: Vec<Ident> = variants
        .iter()
        .map(|v| format_ident!("__token_{}", v))
        .collect();
    let token_trait = crate::bridge::token_trait(name, &variants);
    // The kind ABI, one emitter however else this expansion differs
    // (see `abi`): a lexer of bytes, whose module already allows the
    // constants' case.
    let abi = kind_abi(name, &variants, false, true);
    let (k_consts, kind_count, text, kind_index) = (&abi.consts, &abi.count, &abi.text, &abi.index);
    let end_kind = tokens.len();

    let spellings = tokens.iter().filter_map(|(v, forms)| {
        let [
            LoweredForm {
                header,
                then: Then::Plain,
                ..
            },
        ] = &forms[..]
        else {
            return None;
        };
        let text = header.literal()?;
        let spelled = format_ident!("S_{}", v);
        let doc = format!("How `{v}` is spelled: the token is these bytes and nothing else.");
        Some(quote! {
            #[doc = #doc]
            #[allow(dead_code, non_upper_case_globals)]
            pub const #spelled: &[u8] = &[#(#text),*];
        })
    });

    // An end token is no bytes, and a grammar may name it as an exact terminal.
    let end_spelling = end.iter().map(|v| {
        let spelled = format_ident!("S_{}", v);
        quote! {
            /// The end token is spelled with nothing: it is where a
            /// container's last item stops. A container of no count is
            /// closed by the end token's own bytes, which are not this.
            #[allow(dead_code, non_upper_case_globals)]
            pub const #spelled: &[u8] = &[];
        }
    });
    let end_spelling = quote! { #(#end_spelling)* };

    let form_kinds: Vec<usize> = listed.iter().map(|(kind, _)| *kind).collect();
    let (form_headers, form_thens): (Vec<TokenStream2>, Vec<TokenStream2>) =
        listed.iter().map(|(_, form)| baked(form)).unzip();

    // The scanner: a table where a first byte settles a header, the
    // run-time engine where it doesn't.
    // What `Headers::RICH` is of this lexer.
    let rich = top.is_some() || listed.iter().any(|(_, form)| match form.then {
        then if then.as_extent().is_some() => true,
        Then::Bytes(count) | Then::Items(count) => matches!(count.from.written(), Written::Little(_) | Written::Varint),
        Then::Plain => false,
    });
    let with_top = top.as_ref().map(|(kind, form)| {
        let (header, then) = baked(form);
        quote! { .and_then(|lexer| lexer.with_top(#counted::Form { kind: #kind, header: #header, then: #then })) }
    });

    // The scanner. Where a first byte settles each header, a table by
    // that byte; where it doesn't, the headers' IR: a prefix code with
    // no way in it walked by a table a byte, else its automaton printed
    // as code as a text lexer's is, `ir_arms`, the IR a constant inside
    // the function for the error and the states past the budget; and
    // past the cap of merged states, the IR walked by its tables.
    let printed = |ir: &parso_core::ir::LexIr| -> Option<TokenStream2> {
        let parso_core::ir::Tables::Merged(a) = ir.mode(0).tables() else { return None };
        if let Err(why) = ir.verify() {
            panic!("the headers' IR is not their automaton: {why}");
        }
        if crate::dump::dumping() {
            eprintln!("headers: {}", crate::ir_arms::census(a, crate::ir_arms::CODED_STATES));
        }
        let code = match by_table(a) {
            Some(code) => code,
            None => crate::ir_arms::token(a, &HeaderSite { runtime }, crate::ir_arms::CODED_STATES)?,
        };
        let baked: TokenStream2 = ir.bake(&runtime.to_string()).parse().expect("an expression");
        Some(quote! {
            static IR: #runtime::ir::LexIr = #baked;
            let mut i = start;
            #code
        })
    };
    let found = quote! {
        ::core::result::Result<::core::option::Option<(u8, usize)>, #runtime::lex::LexError>
    };
    let header = quote! {
        ::core::result::Result<(usize, #counted::Then, usize), #runtime::lex::LexError>
    };
    // Whether a header can be past what a token keeps of its length.
    let long = lexer.longest_header().is_none_or(|n| n > parso_core::counted::HEADER_MOST);
    let first = lexer.first_bytes().map(|first| {
        let rows = first.iter().map(|row| {
            let (kind, header) = (row.kind, row.header);
            let then = crate::baked(&row.then.bake(&core));
            quote! { #counted::FirstByte { kind: #kind, header: #header, then: #then } }
        });
        quote! {
            static FIRST: #counted::FirstBytes = [#(#rows),*];
            static TABLE: #counted::Tabled<#rich> = #counted::Tabled { first: &FIRST, end: #end_kind };
        }
    });
    let automaton = match first {
        Some(_) => None,
        None => lexer.headers_ir().filter(|_| listed.len() <= 255).as_ref().and_then(printed),
    };
    // The top form's header, if there is one: `None` where its automaton
    // is past the limit.
    let top_code = match (top, lexer.top_ir().as_ref().and_then(printed)) {
        (None, _) => Some(quote! {}),
        (Some(_), None) => None,
        (Some((kind, form)), Some(walk)) => {
            let then = crate::baked(&form.then.bake(&core));
            Some(quote! {
                #[inline]
                fn top(&self, input: &[u8], at: usize) -> ::core::option::Option<#header> {
                    fn top_at(bytes: &[u8], start: usize) -> #found {
                        #walk
                    }
                    ::core::option::Option::Some(top_at(input, at).map(|found| {
                        let (_, len) = found.expect("a header or an error");
                        (#kind, #then, len)
                    }))
                }
            })
        }
    };
    let scanner = match (first, automaton, top_code) {
        (Some(first), _, Some(top_code)) if top.is_none() => {
            let _ = top_code;
            quote! {
                #first

                /// What finds a token's header: a table by first byte.
                pub type Scanner = #counted::Tabled<#rich>;

                /// The scanner, one table.
                #[inline]
                pub fn scanner() -> &'static Scanner {
                    &TABLE
                }
            }
        }
        (first, automaton, Some(top_code)) if first.is_some() || automaton.is_some() => {
            let (tables, by) = match (first, automaton) {
                (Some(first), _) => (first, quote! { #counted::Headers::header(&TABLE, input, at) }),
                (None, Some(walk)) => {
                    let form_count = listed.len();
                    let rows = listed.iter().map(|(kind, form)| {
                        let (kind, then) = (*kind as u8, crate::baked(&form.then.bake(&core)));
                        quote! { (#kind, #then) }
                    });
                    let tables = quote! {
                        /// Kind and what follows, by form.
                        static FORMS: [(u8, #counted::Then); #form_count] = [#(#rows),*];

                        /// The form whose header starts `bytes[start..]` and the
                        /// header's length, by the headers' automaton.
                        #[inline]
                        fn header_at(bytes: &[u8], start: usize) -> #found {
                            #walk
                        }
                    };
                    let by = quote! {
                        let (form, len) = header_at(input, at)?.expect("a header or an error");
                        let (kind, then) = FORMS[usize::from(form)];
                        ::core::result::Result::Ok((usize::from(kind), then, len))
                    };
                    (tables, by)
                }
                (None, None) => unreachable!("one of the two, by the guard"),
            };
            quote! {
                #tables

                static SCANNER: Scanner = Scanner(());

                /// What finds a token's header: tables written out when
                /// the macro expanded, nothing built at run time.
                #[derive(::core::clone::Clone, ::core::marker::Copy)]
                pub struct Scanner(());

                impl #counted::Headers for Scanner {
                    const RICH: bool = #rich;
                    const LONG: bool = #long;

                    fn end(&self) -> usize {
                        #end_kind
                    }

                    #[inline]
                    fn header(&self, input: &[u8], at: usize) -> #header {
                        #by
                    }

                    #top_code
                }

                /// The scanner, tables and nothing built.
                #[inline]
                pub fn scanner() -> &'static Scanner {
                    &SCANNER
                }
            }
        }
        // An automaton past the state limit: the headers' IR, a constant,
        // the tokens' automata apart in it and walked together.
        _ => {
            let bake = |ir: parso_core::ir::LexIr| -> TokenStream2 {
                if let Err(why) = ir.verify() {
                    panic!("the headers' IR is not their automaton: {why}");
                }
                ir.bake(&runtime.to_string()).parse().expect("an expression")
            };
            let Some(headers) = lexer.headers_ir().map(bake) else {
                return Err(syn::Error::new(name.span(), "a header of this lexer has no automaton").into());
            };
            let top_ir = match (&top, lexer.top_ir().map(bake)) {
                (None, _) => quote! { ::core::option::Option::None },
                (Some((kind, form)), Some(ir)) => {
                    let then = crate::baked(&form.then.bake(&core));
                    quote! {{
                        static TOP: #runtime::ir::LexIr = #ir;
                        ::core::option::Option::Some((&TOP, #kind, #then))
                    }}
                }
                (Some(_), None) => {
                    return Err(syn::Error::new(name.span(), "the top header of this lexer has no automaton").into())
                }
            };
            quote! {
                static HEADERS: #runtime::ir::LexIr = #headers;
                static SCANNER: Scanner = #counted::ByIr {
                    headers: &HEADERS,
                    forms: &[#((#form_kinds, #form_thens)),*],
                    end: #end_kind,
                    top: #top_ir,
                };

                /// What finds a token's header: the headers' IR, their
                /// automaton being too large to write out as code.
                pub type Scanner = #counted::ByIr;

                /// The scanner, a constant and nothing built.
                #[inline]
                pub fn scanner() -> &'static Scanner {
                    &SCANNER
                }
            }
        }
    };

    let dsl = crate::lexer::dsl_const("lexer", &parso_dsl::print::bytes(&parsed.model));
    let expanded = quote! {
        #[allow(non_camel_case_types, non_upper_case_globals)]
        #vis mod #module {
            #dsl

            #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq, ::core::hash::Hash)]
            #[repr(u8)]
            pub enum #name {
                #(#variants),*
            }

            #(
                #[doc(hidden)]
                pub struct #markers;
            )*
            #token_trait

            #k_consts

            #(#spellings)*

            #text

            #end_spelling

            #kind_count

            /// Token index → variant.
            #[inline]
            pub fn kind_of(kind: usize) -> #name {
                match kind {
                    #(#indices => #name::#variants,)*
                    _ => ::core::unreachable!("kind indices come from the macro"),
                }
            }

            #kind_index

            /// A whole input's tokens: byte spans with each token's
            /// kind beside it. An end token is an empty span where its
            /// container's last item stops.
            #[derive(::core::clone::Clone, ::core::fmt::Debug, ::core::default::Default)]
            pub struct Structural {
                /// `(start, end)` byte pairs.
                pub spans: ::std::vec::Vec<(u32, u32)>,
                /// The kind of every span, index form.
                pub kinds: ::std::vec::Vec<u8>,
            }

            /// The reference lexer from the same rules the checks
            /// passed at expansion, built on the call: what the
            /// scanner is held to.
            #[allow(dead_code)]
            pub fn lexer() -> #counted::CountedLexer {
                #counted::CountedLexer::new(
                    #end_kind,
                    ::std::vec![#(#counted::Form { kind: #form_kinds, header: #form_headers, then: #form_thens }),*],
                )
                #with_top
                .expect("the checks passed when the macro expanded")
            }

            #scanner

            /// The tokens of `input` one at a time, nothing kept but
            /// the open containers.
            #[allow(dead_code)]
            #[inline]
            pub fn cursor(input: &[u8]) -> #counted::Cursor<'_, Scanner> {
                #counted::Cursor::new(scanner(), input, #counted::CountedLexer::DEFAULT_MAX_DEPTH)
            }

            /// This lexer with one token lexed ahead: what a reader
            /// stands on.
            #[allow(dead_code)]
            pub type Ahead<'i> = #counted::Ahead<'i, Scanner>;

            /// [`Ahead`] at the start of `input`.
            #[allow(dead_code)]
            #[inline]
            pub fn ahead(input: &[u8]) -> Ahead<'_> {
                #counted::Ahead::new(scanner(), input)
            }

            /// How a call of [`TokenSource::next_chunk`] ended.
            #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
            #[must_use]
            pub enum Chunk {
                /// The chunk's bound was reached, and the input goes on.
                More,
                /// The input ended, `depth` modes still open (always zero
                /// for a byte lexer).
                End(usize),
            }

            /// The input as a resident stream of tokens, a chunk at a
            /// time: wraps [`#counted::Cursor`] and fills the caller's
            /// [`Structural`] buffer with up to [`Self::CHUNK`] tokens
            /// per call.
            pub struct TokenSource<'i> {
                cursor: #counted::Cursor<'i, Scanner>,
                input_len: usize,
                error: ::core::option::Option<#counted::CountedError>,
            }

            impl<'i> TokenSource<'i> {
                /// How many tokens one [`next_chunk`](Self::next_chunk) scans at most.
                pub const CHUNK: usize = 64;

                /// At the start of `input`.
                pub fn new(input: &'i [u8]) -> Self {
                    let error = if input.len() > u32::MAX as usize {
                        ::core::option::Option::Some(#counted::CountedError::TooLong)
                    } else {
                        ::core::option::Option::None
                    };
                    TokenSource {
                        cursor: cursor(input),
                        input_len: input.len(),
                        error,
                    }
                }

                /// At the start of `input` again, on the same source.
                pub fn reset(&mut self, input: &'i [u8]) {
                    self.cursor = cursor(input);
                    self.input_len = input.len();
                    self.error = if input.len() > u32::MAX as usize {
                        ::core::option::Option::Some(#counted::CountedError::TooLong)
                    } else {
                        ::core::option::Option::None
                    };
                }

                /// Up to [`Self::CHUNK`] tokens into `out`, emptied first.
                pub fn next_chunk(
                    &mut self,
                    out: &mut Structural,
                ) -> ::core::result::Result<Chunk, #counted::CountedError> {
                    self.next_chunk_with_limit(out, Self::CHUNK)
                }

                /// [`next_chunk`](Self::next_chunk) with a bound of the
                /// caller's, one token at least.
                #[doc(hidden)]
                pub fn next_chunk_with_limit(
                    &mut self,
                    out: &mut Structural,
                    limit: usize,
                ) -> ::core::result::Result<Chunk, #counted::CountedError> {
                    ::core::assert!(limit > 0, "a chunk scans at least one token");
                    out.spans.clear();
                    out.kinds.clear();
                    if let ::core::option::Option::Some(e) = &self.error {
                        return ::core::result::Result::Err(::core::clone::Clone::clone(e));
                    }
                    let mut scanned = 0usize;
                    while scanned < limit {
                        match self.cursor.next() {
                            ::core::option::Option::Some(::core::result::Result::Ok(token)) => {
                                out.spans.push((token.start as u32, (token.start + token.len) as u32));
                                out.kinds.push(token.kind as u8);
                                scanned += 1;
                            }
                            ::core::option::Option::Some(::core::result::Result::Err(e)) => {
                                self.error = ::core::option::Option::Some(::core::clone::Clone::clone(&e));
                                if scanned > 0 {
                                    return ::core::result::Result::Ok(Chunk::More);
                                }
                                return ::core::result::Result::Err(e);
                            }
                            ::core::option::Option::None => {
                                return ::core::result::Result::Ok(Chunk::End(0));
                            }
                        }
                    }
                    let _ = self.input_len;
                    ::core::result::Result::Ok(Chunk::More)
                }
            }

            /// Lexes the whole input.
            #[allow(dead_code)]
            pub fn lex(input: &[u8]) -> ::core::result::Result<Structural, #counted::CountedError> {
                if input.len() > u32::MAX as usize {
                    return ::core::result::Result::Err(#counted::CountedError::TooLong);
                }
                let mut out = Structural::default();
                // Pulled as a reader pulls: most tokens in line, the rest by a call.
                for token in cursor(input) {
                    let token = token?;
                    out.spans.push((token.start as u32, (token.start + token.len) as u32));
                    out.kinds.push(token.kind as u8);
                }
                ::core::result::Result::Ok(out)
            }

            /// [`lex`], under the name a grammar asks a lexer by.
            #[allow(dead_code)]
            #[inline]
            pub fn structural(input: &[u8]) -> ::core::result::Result<Structural, #counted::CountedError> {
                lex(input)
            }

            /// [`structural`] with an open-mode depth of `0` (byte lexers have no modes).
            #[allow(dead_code)]
            #[inline]
            pub fn structural_open(input: &[u8]) -> ::core::result::Result<(Structural, usize), #counted::CountedError> {
                lex(input).map(|s| (s, 0))
            }
        }
    };
    Ok(LexerOut {
        module: expanded,
        // A lexer of bytes has no IR: its scanner is its own tables.
        ir: None,
        kinds: abi,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use parso_core::counted::Count;
    use parso_dsl::bytes::Bytes;

    fn parse(text: &str) -> syn::Result<ByteLexerInput> {
        syn::parse_str::<ByteLexerInput>(text)
    }

    fn expanded(text: &str) -> String {
        expand(parse(text).expect("parses"), &quote! { ::parso })
            .expect("expands")
            .module
            .to_string()
    }

    fn refused(text: &str) -> String {
        match parse(text) {
            Err(e) => e.to_string(),
            Ok(parsed) => match expand(parsed, &quote! { ::parso }) {
                Err(refused) => refused.out.to_string(),
                Ok(out) => panic!("not refused: {}", out.module),
            },
        }
    }

    #[test]
    fn a_field_is_the_bytes_its_header_ends_with() {
        let parsed = parse("bytes T { S = 0xD9 bytes(u8) | 0xDA bytes(u16 + 1) | [0xA0..=0xBF] bytes(tag & 0x1F); }").unwrap();
        let forms = &parsed.lowered.tokens[0].forms;
        let any = |n| Bytes::Times(Box::new(Bytes::Any), n);
        assert_eq!(forms[0].header, Bytes::Concat(vec![Bytes::Text(vec![0xD9]), any(1)]));
        assert_eq!(forms[0].then, Then::Bytes(Count::field(1)));
        assert_eq!(forms[1].header, Bytes::Concat(vec![Bytes::Text(vec![0xDA]), any(2)]));
        assert_eq!(forms[1].then, Then::Bytes(Count::field(2).plus(1)));
        assert_eq!(forms[2].header, Bytes::Class(vec![(0xA0, 0xBF)], false));
        assert_eq!(forms[2].then, Then::Bytes(Count::tag(0x1F)));
    }

    #[test]
    fn a_count_is_times_and_plus_a_constant() {
        let parsed = parse("bytes T { M = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16); N = 0xC0; end E; }").unwrap();
        let forms = &parsed.lowered.tokens[0].forms;
        assert_eq!(forms[0].then, Then::Items(Count::tag(0x0F).times(2)));
        assert_eq!(forms[1].then, Then::Items(Count::field(2).times(2)));
        let parsed = parse("bytes T { A = 0x9F items(..) | 0x9B items(u64); G = 0xC0 items(1); N = 0; end E = 0xFF; }").unwrap();
        assert_eq!(parsed.lowered.tokens[0].forms[0].then, Then::OPEN);
        assert_eq!(
            parsed.lowered.tokens[0].forms[1].then,
            Then::Items(Count::field(8))
        );
        assert_eq!(
            parsed.lowered.tokens[1].forms[0].then,
            Then::Items(Count::tag(0).plus(1))
        );
        assert_eq!(parsed.lowered.close.as_ref().unwrap().then, Then::CLOSE);
        assert_eq!(
            parsed.lowered.end.as_ref().map(|(name, _)| name.as_str()),
            Some("E")
        );
    }

    #[test]
    fn a_first_byte_that_settles_headers_is_a_table() {
        let out = expanded("pub bytes T { A = 0x01 any{2}; B = [0x02 0x03] bytes(tag & 0x03); }");
        assert!(out.contains("static FIRST"), "{out}");
        assert!(out.contains("pub enum Chunk"), "{out}");
        assert!(out.contains("pub struct TokenSource"), "{out}");
        assert!(!out.contains("LazyLock"), "{out}");
        assert!(out.contains("pub mod t"), "{out}");
        assert!(out.contains("K_A") && out.contains("__token_B"), "{out}");
        // Two bytes then two: the second byte tells, so the automaton.
        let out = expanded("bytes T { A = 0x01 0x02; B = 0x01 0x03; }");
        assert!(!out.contains("static FIRST"), "{out}");
        assert!(out.contains("static FORMS") && out.contains("pub struct Scanner"), "{out}");
        assert!(!out.contains("LazyLock"), "{out}");
    }

    #[test]
    fn headers_past_the_tables_are_their_ir_and_nothing_is_built() {
        let forms = |tail: &str| (0..128).map(|n| format!("0x{n:02X} {tail}")).collect::<Vec<_>>().join(" | ");
        let out = expanded(&format!("bytes T {{ A = {}; B = {}; top D = extent(u32le - 4); end E; }}", forms("0x02"), forms("0x03 0x04")));
        assert!(out.contains("static HEADERS") && out.contains("static TOP") && out.contains("counted :: ByIr"), "{}", &out[..2000]);
        assert!(!out.contains("LazyLock") && !out.contains("OnceLock"));
        // And no lexer's expansion has a lock.
        let out = expanded("pub bytes T { A = 0x01 any{2}; B = [0x02 0x03] bytes(tag & 0x03); }");
        assert!(!out.contains("LazyLock") && !out.contains("OnceLock"));
    }

    #[test]
    fn a_literal_token_has_its_spelling() {
        let out = expanded("bytes T { Nil = 0xC0; Magic = b\"PK\" 0x03; Int = [0x00..=0x0F]; Two = 0x80 | 0x81; }");
        assert!(out.contains("pub const S_Nil : & [u8] = & [192u8]"), "{out}");
        assert!(out.contains("pub const S_Magic : & [u8] = & [80u8 , 75u8 , 3u8]"), "{out}");
        assert!(!out.contains("S_Int") && !out.contains("S_Two"), "{out}");
    }

    #[test]
    fn what_is_refused_is_said_by_the_tokens_names() {
        let e = refused("bytes T { A = 0x01; B = 0x01 0x02; }");
        assert!(e.contains("a `A` can be the start of a `B`"), "{e}");
        let e = refused("bytes T { A = [0x01..=0x05]; B = [0x05..=0x09]; }");
        assert!(e.contains("tokens `A` and `B` both match some bytes"), "{e}");
        let e = refused("bytes T { A = 0x01 | 0x01; }");
        assert!(e.contains("two forms of `A` match the same bytes"), "{e}");
        let e = refused("bytes T { A = 0x01+; }");
        assert!(e.contains("a `A` can be the start of a `A`"), "{e}");
        let e = refused("bytes T { A = 0x01?; }");
        assert!(e.contains("token `A` can be no bytes at all"), "{e}");
        let e = refused("bytes T { A = 0x01 bytes(0 * u8); }");
        assert!(e.contains("multiplied by zero"), "{e}");
    }

    #[test]
    fn a_container_of_bytes_and_the_counts_it_is_said_by() {
        let parsed = parse(
            "bytes T { top D = extent(u32le - 4); A = 0x30 extent(u8) | 0x31 extent(u24); B = 0x02 bytes(varint + 1); S = 0; end E; }",
        )
        .unwrap();
        let (kind, top) = parsed.lowered.top.as_ref().unwrap();
        assert_eq!(
            (*kind, top.then),
            (0, Then::extent(Count::little(4).plus(-4)))
        );
        // A top token's header is its field and nothing before it.
        assert_eq!(
            top.header,
            Bytes::Concat(vec![Bytes::Times(Box::new(Bytes::Any), 4)])
        );
        assert!(parsed.lowered.tokens[0].forms.is_empty());
        assert_eq!(
            parsed.lowered.tokens[1].forms[0].then.as_extent(),
            Some(Count::field(1))
        );
        assert_eq!(
            parsed.lowered.tokens[1].forms[1].then.as_extent(),
            Some(Count::field(3))
        );
        assert_eq!(
            parsed.lowered.tokens[2].forms[0].then,
            Then::Bytes(Count::varint().plus(1))
        );
        // A varint is no fixed number of bytes: tables of the automaton, and a
        // scanner that says it has what a plain one has not.
        let out = expanded("bytes T { A = 0x30 extent(u8); B = 0x02 bytes(varint); end E; }");
        assert!(out.contains("static FORMS") && out.contains("const RICH : bool = true"), "{out}");
        assert!(!out.contains("LazyLock"), "{out}");
        // Headers that are a prefix code with no way in them are walked
        // by a table of bytes made of their IR, the IR beside it for the error.
        assert!(out.contains("static __PARSO_H : [u8 ;") && out.contains("IR . refusal (0 , bytes , start)"), "{}", &out[..200]);
        // A name up to its closing byte is a way of its state: the
        // automaton printed as code, a state a block.
        let out = expanded("bytes T { A = 0x01 [^0x00]* 0x00 bytes(4); B = 0x02 [^0x00]* 0x00; }");
        assert!(out.contains("static FORMS") && out.contains("static IR : :: parso :: ir :: LexIr") && !out.contains("__PARSO_H :"), "{}", &out[..200]);
        // A first byte settles these, and the table says the same.
        let out = expanded("bytes T { A = 0x30 extent(u8); B = 0x02 bytes(u16le); end E; }");
        assert!(out.contains("Tabled < true >"), "{out}");
        let out = expanded("bytes T { A = 0x30 items(u8); B = 0x02 bytes(u16); end E; }");
        assert!(out.contains("Tabled < false >"), "{out}");
        // Under a top token the scanner reads it too.
        let out = expanded("bytes T { top D = extent(u32le - 4); A = 0x30; end E; }");
        assert!(out.contains("fn top_at") && out.contains("with_top"), "{out}");

        assert!(refused("bytes T { A = 0x30 extent(2 * u8); end E; }").contains("a length in bytes is not multiplied"));
        assert!(refused("bytes T { A = 0x30 extent(0); end E; }").contains("a container of no bytes holds nothing"));
        assert!(refused("bytes T { A = 0x30 extent(u8); }").contains("name it with `end End;`"));
        assert!(refused("bytes T { top D = bytes(u8); A = 0; }").contains("the top token is a container"));
        assert!(refused("bytes T { top D = extent(u8); top F = extent(u8); A = 0; end E; }").contains("declared twice"));
        assert!(refused("bytes T { top D = extent(u8); end E; }").contains("the lexer has no tokens"));
        assert!(refused("bytes T { A = 0x30 bytes(u8 - 200); }").contains("0 to 127"));
        assert!(refused("bytes T { A = 0x30 bytes(u12); }").contains("a count is read from"));
        assert!(refused("bytes T { A = extent(tag & 0x0F); end E; }").contains("can be no bytes at all"));

        // A part with a name is what it names.
        let named =
            parse("bytes T { let name = [^0x00]* 0x00; A = 0x01 name any; B = 0x02 name; }")
                .unwrap();
        let plain =
            parse("bytes T { A = 0x01 [^0x00]* 0x00 any; B = 0x02 [^0x00]* 0x00; }").unwrap();
        assert_eq!(
            named.lowered.tokens[0].forms[0].header.re(),
            plain.lowered.tokens[0].forms[0].header.re()
        );
        assert_eq!(named.lowered.tokens.len(), 2);
        assert!(refused("bytes T { A = 0x01 name; let name = 0x00; }").contains("`let name = …;`"));
        assert!(refused("bytes T { let n = 0x00; let n = 0x01; A = n; }").contains("`n` is named twice"));

        // `{..n}` is up to that many.
        let upto = parse("bytes T { A = 0x01 [0x80..=0xFF]{..2} 0x00; }").unwrap();
        let spelled = parse("bytes T { A = 0x01 ([0x80..=0xFF] [0x80..=0xFF]?)? 0x00; }").unwrap();
        assert!(
            upto.lowered.tokens[0].forms[0]
                .header
                .re()
                .equivalent_over(&spelled.lowered.tokens[0].forms[0].header.re(), Some(&0x02))
        );

        // `last`: the count's field is bytes the header was written
        // with, and the header is no longer for it.
        let last = parse("bytes T { A = 0x30 [0x00..=0x7F] extent(last) | 0x30 0x82 [0x01..=0xFF] any extent(last u16); B = 0x02 bytes(u8); end E; }").unwrap();
        let forms = &last.lowered.tokens[0].forms;
        assert_eq!(forms[0].then.as_extent(), Some(Count::field(1)));
        assert_eq!(forms[1].then.as_extent(), Some(Count::field(2)));
        let written =
            parse("bytes T { A = 0x30 [0x00..=0x7F] | 0x30 0x82 [0x01..=0xFF] any; }").unwrap();
        assert_eq!(
            forms[0].header.re(),
            written.lowered.tokens[0].forms[0].header.re()
        );
        assert_eq!(
            forms[1].header.re(),
            written.lowered.tokens[0].forms[1].header.re()
        );
        assert!(
            refused("bytes T { A = 0x30 any bytes(last varint); }")
                .contains("`last` is before a field")
        );
    }

    #[test]
    fn what_a_byte_lexer_does_not_have_is_said() {
        assert!(refused("bytes T { ws = 0x20; A = 0x01; }").contains("a byte lexer has no `ws`"));
        assert!(refused("bytes T { A = \"text\"; }").contains("text in quotes is a char lexer's"));
        assert!(refused("bytes T { A = 300; }").contains("a byte is 0 to 255"));
        assert!(refused("bytes T { A = 0x90 items(tag & 0x0F); }").contains("name it with `end End;`"));
        assert!(refused("bytes T { A = 0x9F items(..); N = 0; end E; }").contains("say them, `end End = 0xFF;`"));
        assert!(refused("bytes T { A = 0x90 items(u8); end E = 0xFF; }").contains("so the end token is no bytes"));
        assert!(refused("bytes T { A = 0x5F bytes(..); }").contains("nothing else is uncounted"));
        assert!(refused("bytes T { A = 0x90; end E; }").contains("nothing ends"));
        assert!(refused("bytes T { A = 0x90 bytes(u128); }").contains("a count is read from"));
        assert!(refused("bytes T { A = 0x90; A = 0x91; }").contains("duplicate token name"));
        assert!(refused("bytes T { A = [0x05..=0x01]; }").contains("the range is empty"));
        assert!(refused("bytes T { }").contains("the lexer has no tokens"));
    }
}
