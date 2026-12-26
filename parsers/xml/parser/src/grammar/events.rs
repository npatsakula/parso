//! XML's events through the grammar's `semantics;`: a session
//! (`Session`) fed a document's tokens one at a time, stopping after each
//! positioned action, which is where an event is made, and read as a pull
//! reader — `Session::next_event` gives one committed event a call and
//! keeps the rest, the walk's
//! refusals and its cursor included. The specialized walk is still the
//! public one ([`Events`](crate::Events)): the session reads an
//! element-heavy document about three times slower (the bench
//! `events/pull`), the LR walk's and the action stacks' cost per reduction
//! against the walk's own stack. [`build`](events::build) folds the session
//! into a batch — the walk's events and verdict, what it made before a
//! refusal kept ([`Built`](events::Built)) — and the differential tests
//! hold both to the walk, the session step by step.
//!
//! How it goes:
//!
//! * The tokens are the walk's own batch (`crate::events::tokens`): the emitted
//!   scanner's where it reads the document, else the byte engine's up to
//!   where it refused, so a fault of shape before a stuck byte is found
//!   first, as the walk finds it, and a mode the input ends inside keeps
//!   its tokens.
//! * `Builder` is the semantics: each action pushes the event the walk
//!   emits there, and refuses with the walk's own finding
//!   (`crate::checks`). `@opened` keeps the tag's name and attributes
//!   for `@start` or `@empty`, since the grammar hands those nothing of
//!   the tag; `@dup` looks at an attribute's name before its value is
//!   decoded, as the walk does, and the late duplicates of a long tag are
//!   the walk's too, at `@opened`.
//! * A production's span begins where its first token does, which omits
//!   the `<` of a start tag and the `</` of an end tag; the driver notes
//!   where each was shifted, for the nesting limit's, the mismatch's and
//!   the unclosed element's offsets.
//! * An action reduces on the token after its prefix, and that is where
//!   the session stops for it: `@opened` on the `>` or `/>` after a tag's
//!   name and attributes, `@end` on what follows the element, the run
//!   actions on what ends the run. The walk makes an end tag's event on
//!   its `>` and a run's on a look past the run, so at the end of the
//!   input those actions wait for a token there is none of: where the
//!   walk would stand between events there (a child's end tag, or a run,
//!   the last token), one synthetic `</` of an empty span is fed to let
//!   them reduce, and the walk's own word for the end is reported in place
//!   of the grammar's refusal of the `</`. Elsewhere the end is the
//!   grammar's to refuse, mid-event as the walk refuses it. An action
//!   whose prefix is one symbol — `@dup` on the name, `@start` on its
//!   `>`, `@empty` on its `/>`, a comment, CDATA or a processing
//!   instruction — the walk reduces as that token is shifted, whatever
//!   stands after it, so it never waits: a duplicate attribute is found
//!   at its name as the walk finds it, a missing `=` after it or not.
//! * A scanner's refusal is reported once the actions over the tokens
//!   before it have run, as the walk reaches it after their events. A run
//!   is not one of those: the walk's look past it is the refusal, so the
//!   run's action is run for its finding alone and what it made is cut
//!   back.
//! * The same waits for a token after the root's end tag: `@end` reduces
//!   on what follows the element, which at the root is the epilog's few
//!   tokens or the end. A token after the root that is no epilog's
//!   (`<b/>` after `<a></a>`) is refused by the walk after it emitted the
//!   end tag, and by the grammar before the action ran; the end is fed in
//!   that token's place there, and the refusal said as the walk says it.

use std::borrow::Cow;

use parso_core::read::Reader;
use parso_core::span::Span;

use super::xml_grammar::semantics::{self, Progress, Semantics};
use super::xmllex::{self, XmlLex as K};
use crate::events::{attr_value, expand_entity, tokens};
use crate::{Attr, Error, Event, checks};

/// What [`build`] made of a document: its events, those made before the
/// end or before the refusal, in order; and its verdict.
#[derive(Debug)]
pub struct Built<'a> {
    pub events: Vec<Event<'a>>,
    pub result: Result<(), Error>,
}

/// Reads `input` through the grammar's semantics in a batch, elements
/// nesting `max_depth` deep: the walk's events and the walk's verdict — a
/// fold of the session's pulls.
pub fn build<'i>(input: &'i str, max_depth: u32) -> Built<'i> {
    let mut session = Session::new(input, max_depth);
    let mut events = Vec::new();
    loop {
        match session.next_event() {
            Ok(Some(e)) => events.push(e),
            Ok(None) => return Built { events, result: Ok(()) },
            Err(e) => return Built { events, result: Err(e) },
        }
    }
}

/// The tokens the batches below take, lexed as the session lexes them
/// ([`build`](build)'s own): the end's marker left off, and no synthetic `</`,
/// which the batches cannot be given. One span per kind.
#[doc(hidden)]
pub fn batch_tokens(input: &str) -> (Vec<(u32, u32)>, Vec<u8>) {
    let (mut spans, kinds, _, _) = tokens_of(input);
    spans.truncate(kinds.len());
    (spans, kinds)
}

/// [`build`](build) in one walk that stops at nothing: the public `WalkIr`
/// batch (`semantics::parse_tokens`) run through the whole input with the
/// session's `Builder` fed to its methods. Two things are the batch's own,
/// not the session's: the end is the end of input after the last token, so
/// an event that waits for the synthetic `</` (a run at the end, a child's
/// end tag at the end) is not made and the grammar refuses there; and the
/// builder is not told of the tokens as they are shifted, so a finding's
/// `<` or `</` is not placed here. On a valid document the events are the
/// session's.
#[doc(hidden)]
pub fn batch_walk<'i>(input: &'i str, max_depth: u32) -> Built<'i> {
    let (spans, kinds) = batch_tokens(input);
    batch_walk_tokens(input, &spans, &kinds, max_depth)
}

/// [`batch_walk`] over tokens lexed already ([`batch_tokens`]): the walk
/// alone, for a number with the lexing left out.
#[doc(hidden)]
pub fn batch_walk_tokens<'i>(input: &'i str, spans: &[(u32, u32)], kinds: &[u8], max_depth: u32) -> Built<'i> {
    let mut builder = Builder::with_capacity(input, max_depth, kinds.len() / 3);
    let result = semantics::parse_tokens(input, spans, kinds, &mut builder).map_err(error);
    Built { events: builder.events, result }
}

/// [`batch_walk`] over the reference LR batch (`semantics::__parso_parse_tokens_lr`):
/// the LR walk's reductions over the fold's storage, the same `Builder` fed to
/// its methods, with the same two differences from the session.
#[doc(hidden)]
pub fn batch_lr<'i>(input: &'i str, max_depth: u32) -> Built<'i> {
    let (spans, kinds) = batch_tokens(input);
    batch_lr_tokens(input, &spans, &kinds, max_depth)
}

/// [`batch_lr`] over tokens lexed already ([`batch_tokens`]).
#[doc(hidden)]
pub fn batch_lr_tokens<'i>(input: &'i str, spans: &[(u32, u32)], kinds: &[u8], max_depth: u32) -> Built<'i> {
    let mut builder = Builder::with_capacity(input, max_depth, kinds.len() / 3);
    let result = semantics::__parso_parse_tokens_lr(input, spans, kinds, &mut builder).map_err(error);
    Built { events: builder.events, result }
}

/// Where the session stands once its tokens are given.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Giving the document's tokens, one at a time.
    Tokens,
    /// The tokens are given and an action waits for one after it: one
    /// synthetic `</` stands for that token.
    Flush,
    /// The end of the input, in place of what stood after the last event.
    End,
    /// Accepted, or refused: nothing more runs.
    Done,
}

/// The commits a step of the walk makes before it stops, and the events
/// [`next_event`](Session::next_event) then hands over one a call: the
/// walk's re-entry is paid once for this many events, and each keeps the
/// cursor it was made at. One is a stop an event.
pub(crate) const COMMIT_BUDGET: u32 = 16;

/// The event walk as a pull reader over the grammar's semantics: the
/// session keeps the walk's tokens (their kinds its own, their spans the
/// parser's own) and gives them to the walk in slices, from where it stands
/// to the next stop; the walk, written in regions, runs each one through
/// and stops after a budget of committed events, asking for no token in
/// between. It tells the builder of each token as it takes it, and
/// [`next_event`](Self::next_event) hands over the committed events one a
/// call, each with the cursor it was made at, with what the walk would say
/// at the end or at a refusal said after the events before it. The reader
/// `Events` may stand on it; the batch [`build`] is its fold. Nothing is
/// replayed: an action runs once, its event is handed over once, and the
/// walk's stack of open elements, the pending tag and the attributes of the
/// tag being read are the builder's, kept from one call to the next.
pub(crate) struct Session<'i> {
    input: &'i str,
    /// Number of real tokens (excluding any synthetic `</` span appended for EOF flush).
    kinds_len: usize,
    /// The commits a step makes before it stops.
    budget: u32,
    /// Next event index to yield from `self.builder.events`.
    head: usize,
    /// True when the scanner finished with all modes closed and no lex error.
    eof_tokens: bool,
    /// The end or the refusal was handed over: the cursor is the walk's at it.
    verdict_returned: bool,
    /// The scanner's refusal where it made one.
    lexing: Option<Error>,
    /// A run is the last token and the scanner refused after it: the walk
    /// looked past the run to the refusal and made no event of it.
    run_at_scanner: bool,
    phase: Phase,
    /// The refusal once made: said after the events before it, and again
    /// whatever is asked after.
    error: Option<Error>,
    /// Where the cursor stood when the walk refused, or was accepted.
    cursor: Option<usize>,
    builder: Builder<'i>,
    parser: semantics::Parser<'i, 'static, Builder<'i>>,
}

impl<'i> Session<'i> {
    /// The session at the start of `input`, elements nesting `max_depth` deep.
    pub(crate) fn new(input: &'i str, max_depth: u32) -> Session<'i> {
        Session::with_budget(input, max_depth, COMMIT_BUDGET)
    }

    /// [`new`](Self::new), a step stopping after `budget` commits: one, an
    /// event a step; the tests' and the benches' to measure the budget.
    pub(crate) fn with_budget(input: &'i str, max_depth: u32, budget: u32) -> Session<'i> {
        let (mut spans, kinds, lexing, eof_tokens) = tokens_of(input);
        let kinds_len = kinds.len();
        let last = kinds.last().copied();
        let run_at_scanner = last.is_some_and(run_piece) && lexing.is_some();
        if !eof_tokens
            && last.is_some_and(|k| matches!(xmllex::kind_of(k as usize), K::End | K::Text | K::Entity))
        {
            spans.push((input.len() as u32, input.len() as u32));
        }
        Session {
            input,
            kinds_len,
            budget: budget.max(1),
            head: 0,
            eof_tokens,
            verdict_returned: false,
            lexing,
            run_at_scanner,
            phase: Phase::Tokens,
            error: None,
            cursor: None,
            builder: Builder::with_capacity(input, max_depth, budget as usize + 2),
            parser: semantics::Parser::with_tokens(input, spans, kinds),
        }
    }

    /// The next event; `None` once the document is read; the walk's refusal
    /// once made, said again whatever is asked after it.
    #[inline(always)]
    pub(crate) fn next_event(&mut self) -> Result<Option<Event<'i>>, Error> {
        if self.head < self.builder.events.len() {
            let idx = self.head;
            self.head = idx + 1;
            let ev = std::mem::replace(&mut self.builder.events[idx], Event::Comment(""));
            return Ok(Some(ev));
        }
        self.next_event_slow()
    }

    #[inline(never)]
    fn next_event_slow(&mut self) -> Result<Option<Event<'i>>, Error> {
        self.builder.events.clear();
        self.parser.clear_committed();
        self.head = 0;
        loop {
            if self.head < self.builder.events.len() {
                let idx = self.head;
                self.head = idx + 1;
                let ev = std::mem::replace(&mut self.builder.events[idx], Event::Comment(""));
                return Ok(Some(ev));
            }
            if self.phase == Phase::Done {
                self.verdict_returned = true;
                return match &self.error {
                    Some(e) => Err(e.clone()),
                    None => Ok(None),
                };
            }
            self.step();
        }
    }

    #[inline]
    fn last_event_pos(&self) -> Option<u32> {
        self.head.checked_sub(1).and_then(|i| self.parser.committed_slice().get(i).copied())
    }

    /// Where the reader's cursor stands.
    pub(crate) fn byte_offset(&self) -> usize {
        if self.verdict_returned {
            self.cursor.unwrap_or_else(|| self.cursor_now())
        } else if let Some(p) = self.last_event_pos() {
            self.at_or_end(p as usize)
        } else {
            self.cursor_now()
        }
    }

    /// The document's bytes from `at` on, `None` where `at` is past the end.
    pub(crate) fn source_from(&self, at: usize) -> Option<&str> {
        self.input.get(at..)
    }

    /// Moves past a text run that's only literal whitespace.
    pub(crate) fn skip_blank(&mut self) -> Result<(), Error> {
        if let Some(event) = self.builder.events.get(self.head) {
            if let Event::Text(Cow::Borrowed(text)) = event {
                if crate::typed::is_blank(text) {
                    self.head += 1;
                }
            }
            return Ok(());
        }
        if self.verdict_returned {
            return match &self.error {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            };
        }
        let at = self.last_event_pos().map_or_else(|| self.parser.position(), |p| p as usize);
        if at >= self.kinds_len {
            return match &self.lexing {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            };
        }
        let Some(kind) = self.parser.kind_at(at) else {
            return match &self.lexing {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            };
        };
        if !matches!(xmllex::kind_of(kind as usize), K::Text) {
            return Ok(());
        }
        let Some((from, to)) = self.parser.span_at(at) else { return Ok(()) };
        if !crate::typed::is_blank(&self.input[from as usize..to as usize]) {
            return Ok(());
        }
        if at + 1 < self.kinds_len
            && matches!(self.parser.kind_at(at + 1), Some(k) if matches!(xmllex::kind_of(k as usize), K::Entity))
        {
            return Ok(());
        }
        match self.next_event() {
            Ok(Some(Event::Text(_))) | Ok(Some(_)) | Ok(None) | Err(_) => Ok(()),
        }
    }

    fn cursor_now(&self) -> usize {
        self.at_or_end(self.parser.position())
    }

    fn span_start(&self, at: usize) -> Option<usize> {
        self.parser.span_at(at).map(|(from, _)| from as usize)
    }

    fn at_or_end(&self, at: usize) -> usize {
        if at >= self.kinds_len {
            return self.end_offset();
        }
        self.span_start(at).unwrap_or_else(|| self.end_offset())
    }

    fn end_offset(&self) -> usize {
        self.lexing.as_ref().and_then(|e| e.offset()).unwrap_or(self.input.len())
    }

    fn last_kind(&self) -> Option<u8> {
        self.parser
            .position()
            .min(self.kinds_len)
            .checked_sub(1)
            .and_then(|i| self.parser.kind_at(i))
    }

    /// One step of the walk.
    fn step(&mut self) {
        let at = self.parser.position();
        let before_len = self.parser.committed_slice().len();
        let closing = [xmllex::K_Closing];
        let said = match self.phase {
            Phase::Tokens if at < self.kinds_len => {
                match self.parser.advance_owned(self.kinds_len, self.eof_tokens, self.budget, &mut self.builder) {
                    Progress::NeedInput => Ok(Progress::NeedInput),
                    Progress::Output => Ok(Progress::Output),
                    Progress::Finished => Ok(Progress::Finished),
                    Progress::Error => Err(self.parser.take_error()),
                }
            }
            Phase::Tokens => {
                let last = self.last_kind();
                let flush = match last.map(|k| xmllex::kind_of(k as usize)) {
                    Some(K::End) => self.builder.stack.len() >= 2,
                    Some(K::Text | K::Entity) => true,
                    _ => false,
                };
                self.phase = if flush { Phase::Flush } else { Phase::End };
                return;
            }
            Phase::Flush => match self.parser.advance_kinds(&closing, false, self.budget, &mut self.builder) {
                Progress::NeedInput => Ok(Progress::NeedInput),
                Progress::Output => Ok(Progress::Output),
                Progress::Finished => Ok(Progress::Finished),
                Progress::Error => Err(self.parser.take_error()),
            },
            Phase::End => match self.parser.advance_kinds(&[], true, self.budget, &mut self.builder) {
                Progress::NeedInput => Ok(Progress::NeedInput),
                Progress::Output => Ok(Progress::Output),
                Progress::Finished => Ok(Progress::Finished),
                Progress::Error => Err(self.parser.take_error()),
            },
            Phase::Done => return,
        };
        let committed = self.parser.committed_slice().len() - before_len;
        match self.phase {
            Phase::Tokens => match said {
                Ok(Progress::Finished) => self.accepted(),
                Ok(_) => {}
                Err(e @ semantics::Error::Syntax(_)) => {
                    let pos = self.parser.position();
                    if pos >= self.kinds_len {
                        self.settle(Err(e));
                        return;
                    }
                    // Cold check: root end tag followed by junk in the epilog.
                    if self.builder.stack.len() == 1
                        && pos >= 2
                        && pos < self.kinds_len
                        && self.parser.kind_at(pos - 1) == Some(xmllex::K_End)
                        && self.parser.kind_at(pos - 2) == Some(xmllex::K_EndName)
                        && let Some(kind) = self.parser.kind_at(pos)
                        && !matches!(xmllex::kind_of(kind as usize), K::TopComment | K::TopPI)
                    {
                        let (nfrom, nto) = self.parser.span_at(pos - 2).expect("end name span");
                        let end_name = &self.input[nfrom as usize..nto as usize];
                        let (from, to) = self.parser.span_at(pos).expect("epilog token span");
                        let text = &self.input[from as usize..to as usize];
                        let epilog_err = Error::at(
                            from as usize,
                            crate::syntax::refused(crate::syntax::Place::Epilog, kind, text),
                        );
                        match self.builder.end(Span::new(0, 0), (), end_name) {
                            Ok(()) => {
                                self.parser.push_committed(pos as u32);
                                self.refused(epilog_err, self.at_or_end(pos + 1));
                            }
                            Err(mismatch) => {
                                self.refused(mismatch, self.at_or_end(pos));
                            }
                        }
                        return;
                    }
                    // Cold check: self-closing root tag followed by junk in the epilog.
                    if self.builder.seen_root
                        && self.builder.stack.is_empty()
                        && let Some(kind) = self.parser.kind_at(pos)
                        && !matches!(xmllex::kind_of(kind as usize), K::TopComment | K::TopPI)
                    {
                        let (from, to) = self.parser.span_at(pos).expect("epilog token span");
                        let text = &self.input[from as usize..to as usize];
                        let epilog_err = Error::at(
                            from as usize,
                            crate::syntax::refused(crate::syntax::Place::Epilog, kind, text),
                        );
                        self.refused(epilog_err, self.at_or_end(pos + 1));
                        return;
                    }
                    let cursor = self.at_or_end(pos + 1);
                    self.refused(error(e), cursor);
                }
                Err(e @ semantics::Error::Semantic(_)) => {
                    let cursor = self.walk_cursor();
                    self.refused(error(e), cursor);
                }
            },
            Phase::Flush => {
                if self.run_at_scanner && committed > 0 {
                    self.drop_run();
                }
                match said {
                    Ok(Progress::Output) => {}
                    Ok(Progress::NeedInput) => self.phase = Phase::End,
                    Ok(_) => self.settle(said),
                    Err(semantics::Error::Semantic(e)) => {
                        let cursor = self.walk_cursor();
                        self.refused(e, cursor);
                    }
                    Err(semantics::Error::Syntax(_)) => self.phase = Phase::End,
                }
            }
            Phase::End => match said {
                Ok(Progress::Output) => {}
                Ok(other) => self.settle(Ok(other)),
                Err(e) => self.settle(Err(e)),
            },
            Phase::Done => {}
        }
    }

    fn drop_run(&mut self) {
        self.builder.events.pop();
        self.parser.pop_committed();
    }

    fn walk_cursor(&self) -> usize {
        self.at_or_end(self.parser.position() + usize::from(self.builder.opened_refused))
    }

    fn refused(&mut self, e: Error, cursor: usize) {
        self.cursor = Some(cursor);
        self.error = Some(e);
        self.phase = Phase::Done;
    }

    fn accepted(&mut self) {
        self.cursor = Some(self.input.len());
        self.phase = Phase::Done;
    }

    fn settle(&mut self, said: Result<Progress, semantics::Error<Error>>) {
        let finding = match &said {
            Err(semantics::Error::Semantic(e)) => Some(e.clone()),
            _ => None,
        };
        let last = self.last_kind();
        let found = finding.is_some();
        let refused = match &self.lexing {
            Some(lex) => finding.or_else(|| Some(lex.clone())),
            None => match said {
                Ok(_) => None,
                Err(semantics::Error::Semantic(e)) => Some(e),
                Err(semantics::Error::Syntax(e)) => {
                    let at = self.input.len();
                    Some(if between(last) { self.builder.at_eof(at).unwrap_or(e) } else { e })
                }
            },
        };
        self.cursor = Some(match &refused {
            Some(e) if self.lexing.as_ref().is_some_and(|l| l == e) => self.end_offset(),
            Some(_) if found => self.walk_cursor(),
            _ => self.input.len(),
        });
        self.phase = Phase::Done;
        if let Some(e) = refused {
            self.error = Some(e);
        }
    }
}

/// The walk's tokens: the emitted scanner's directly on success, or the byte
/// engine's up to where it refused (cold path), with that refusal.
fn tokens_of(input: &str) -> (Vec<(u32, u32)>, Vec<u8>, Option<Error>, bool) {
    let bom = crate::events::bom_len(input.as_bytes()).unwrap_or(0);
    if bom == 0 {
        if let Ok((scan, open)) = xmllex::structural_open(input) {
            return (scan.spans, scan.kinds, None, open == 0);
        }
    } else if let Ok((mut scan, open)) = xmllex::structural_open(&input[bom..]) {
        let b = bom as u32;
        for span in &mut scan.spans {
            *span = (span.0 + b, span.1 + b);
        }
        return (scan.spans, scan.kinds, None, open == 0);
    }
    let batch = tokens(input);
    let mut cur = Reader::over(batch);
    while cur.peek().is_some() {
        cur.bump();
    }
    let lexing = cur.is_done().err();
    let (mut spans, mut kinds) = cur.lexer_mut().take_buffers();
    spans.pop();
    kinds.pop();
    (spans, kinds, lexing, false)
}

fn error(e: semantics::Error<Error>) -> Error {
    match e {
        semantics::Error::Semantic(e) | semantics::Error::Syntax(e) => e,
    }
}

fn run_piece(kind: u8) -> bool {
    matches!(xmllex::kind_of(kind as usize), K::Text | K::Entity)
}

fn between(kind: Option<u8>) -> bool {
    kind.is_none_or(|k| {
        matches!(
            xmllex::kind_of(k as usize),
            K::Enter | K::Empty | K::End | K::Text | K::Entity | K::Comment | K::Cdata | K::PI | K::TopComment | K::TopPI | K::DocEnd
        )
    })
}

/// The events as the walk makes them, over the grammar's reductions.
struct Builder<'i> {
    input: &'i str,
    max_depth: u32,
    events: Vec<Event<'i>>,
    stack: Vec<&'i str>,
    attrs: Vec<Attr<'i>>,
    opened_name: &'i str,
    opened_refused: bool,
    seen_root: bool,
    run_pieces: Vec<(&'i str, bool)>,
}

impl<'i> Builder<'i> {
    fn with_capacity(input: &'i str, max_depth: u32, events_cap: usize) -> Self {
        Builder {
            input,
            max_depth,
            events: Vec::with_capacity(events_cap),
            stack: Vec::with_capacity(16),
            attrs: Vec::with_capacity(8),
            opened_name: "",
            opened_refused: false,
            seen_root: false,
            run_pieces: Vec::new(),
        }
    }

    #[cold]
    fn open_at_of(&self, name: &'i str) -> usize {
        let off = name.as_ptr() as usize - self.input.as_ptr() as usize;
        self.input[..off].rfind('<').expect("start tag opens with `<`")
    }

    #[cold]
    fn closing_at_of(&self, end_name: &'i str) -> usize {
        let off = end_name.as_ptr() as usize - self.input.as_ptr() as usize;
        self.input[..off].rfind("</").expect("end tag opens with `</`")
    }

    fn at_eof(&self, at: usize) -> Option<Error> {
        if let Some(&name) = self.stack.last() {
            let open_at = self.open_at_of(name);
            return Some(Error::unclosed(at, format!("element `{name}`"), Some(open_at..open_at + 1 + name.len())));
        }
        (!self.seen_root).then(|| Error::unexpected(at, ["an element"], None))
    }

    fn pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        match checks::pi_parts(&text[2..text.len() - 2]) {
            Some((target, data)) => {
                self.events.push(Event::PI { target, data });
                Ok(())
            }
            None => Err(Error::at(span.range().start, checks::no_pi_target())),
        }
    }

    #[cold]
    #[inline(never)]
    fn dup_late_err(&mut self) -> Error {
        let (_, again) = checks::repeated_late(self.attrs.iter().map(|a| a.name)).expect("late duplicate");
        let at = again.as_ptr() as usize - self.input.as_ptr() as usize;
        self.opened_refused = true;
        Error::at(at, checks::duplicate(again))
    }

    #[cold]
    #[inline(never)]
    fn too_deep_err(&self, name: &'i str) -> Error {
        Error::at(self.open_at_of(name), checks::too_deep(self.max_depth))
    }

    #[cold]
    #[inline(never)]
    fn mismatched_err(&self, open: &'i str, end_name: &'i str) -> Error {
        Error::at(self.closing_at_of(end_name), checks::mismatched(open, end_name))
    }

    #[inline(always)]
    fn text_of(&mut self, first: &'i str, entity: bool) -> Result<Cow<'i, str>, Error> {
        if !entity && self.run_pieces.is_empty() {
            return Ok(Cow::Borrowed(first));
        }
        self.text_of_slow(first, entity)
    }

    #[cold]
    #[inline(never)]
    fn text_of_slow(&mut self, first: &'i str, entity: bool) -> Result<Cow<'i, str>, Error> {
        let extra: usize = self.run_pieces.iter().map(|p| p.0.len()).sum();
        let mut out = String::with_capacity(first.len() + extra);
        let mut res = push_piece(self.input, &mut out, first, entity);
        if res.is_ok() {
            for &(text, ent) in &self.run_pieces {
                if let Err(e) = push_piece(self.input, &mut out, text, ent) {
                    res = Err(e);
                    break;
                }
            }
        }
        self.run_pieces.clear();
        res.map(|()| Cow::Owned(out))
    }
}

#[cold]
#[inline(never)]
fn dup_err(span: Span, name: &str) -> Error {
    Error::at(span.range().start, checks::duplicate(name))
}

fn push_piece(input: &str, out: &mut String, text: &str, entity: bool) -> Result<(), Error> {
    if entity {
        let at = text.as_ptr() as usize - input.as_ptr() as usize;
        out.push(expand_entity(text, at)?);
    } else {
        out.push_str(text);
    }
    Ok(())
}

impl<'i> semantics::Semantics<'i> for Builder<'i> {
    type Error = Error;
    type Document = ();
    type Mitem = ();
    type Opened = ();
    type Start = ();
    type Empty = ();
    type End = ();
    type Attr = ();
    type Dup = &'i str;
    type Value = Cow<'i, str>;
    type PieceText = ();
    type PieceEntity = ();
    type RunText = ();
    type RunEntity = ();
    type Markup = ();

    fn document_document(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn mitem_comment(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.events.push(Event::Comment(&text[4..text.len() - 3]));
        Ok(())
    }

    fn mitem_pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        self.pi(span, text)
    }

    #[inline]
    fn opened(&mut self, _span: Span, name: &'i str) -> Result<(), Error> {
        if self.attrs.len() > checks::FIRST
            && checks::repeated_late(self.attrs.iter().map(|a| a.name)).is_some()
        {
            return Err(self.dup_late_err());
        }
        self.opened_name = name;
        Ok(())
    }

    #[inline]
    fn start(&mut self, _span: Span) -> Result<(), Error> {
        let name = self.opened_name;
        if self.stack.len() >= self.max_depth as usize {
            return Err(self.too_deep_err(name));
        }
        let attrs = std::mem::take(&mut self.attrs);
        self.stack.push(name);
        self.seen_root = true;
        self.events.push(Event::StartTag { name, attrs, self_closing: false });
        Ok(())
    }

    #[inline]
    fn empty(&mut self, _span: Span) -> Result<(), Error> {
        let name = self.opened_name;
        let attrs = std::mem::take(&mut self.attrs);
        self.seen_root = true;
        self.events.push(Event::StartTag { name, attrs, self_closing: true });
        Ok(())
    }

    #[inline]
    fn end(&mut self, _span: Span, _start: (), end_name: &'i str) -> Result<(), Error> {
        let open = self.stack.pop().expect("an end tag is content, so an element is open");
        if open != end_name {
            return Err(self.mismatched_err(open, end_name));
        }
        self.events.push(Event::EndTag { name: end_name });
        Ok(())
    }

    #[inline]
    fn dup(&mut self, span: Span, name: &'i str) -> Result<&'i str, Error> {
        if checks::among_first(&self.attrs, name) {
            return Err(dup_err(span, name));
        }
        Ok(name)
    }

    #[inline]
    fn attr_attr(&mut self, _span: Span, name: &'i str, value: Cow<'i, str>) -> Result<(), Error> {
        self.attrs.push(Attr { name, value });
        Ok(())
    }

    #[inline]
    fn value_dq(&mut self, span: Span, text: &'i str) -> Result<Cow<'i, str>, Error> {
        attr_value(text, span.range().start)
    }

    #[inline]
    fn value_sq(&mut self, span: Span, text: &'i str) -> Result<Cow<'i, str>, Error> {
        attr_value(text, span.range().start)
    }

    #[inline]
    fn piece_text(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.run_pieces.push((text, false));
        Ok(())
    }

    #[inline]
    fn piece_entity(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.run_pieces.push((text, true));
        Ok(())
    }

    #[inline]
    fn run_text(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        let cow = self.text_of(text, false)?;
        self.events.push(Event::Text(cow));
        Ok(())
    }

    #[inline]
    fn run_entity(&mut self, _span: Span, entity: &'i str) -> Result<(), Error> {
        let cow = self.text_of(entity, true)?;
        self.events.push(Event::Text(cow));
        Ok(())
    }

    #[inline]
    fn markup_elem(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn markup_comment(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.events.push(Event::Comment(&text[4..text.len() - 3]));
        Ok(())
    }

    fn markup_cdata(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.events.push(Event::Cdata(&text[9..text.len() - 3]));
        Ok(())
    }

    fn markup_pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        self.pi(span, text)
    }
}
