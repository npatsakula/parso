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
use std::collections::VecDeque;

use parso_core::read::Reader;
use parso_core::span::Span;

use super::xml_grammar::semantics::{self, Progress};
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
    let (mut spans, kinds, _) = tokens_of(input);
    spans.truncate(kinds.len());
    (spans, kinds)
}

/// [`build`](build) in one walk that stops at nothing: the descent's hidden
/// batch (`__parso_parse_tokens_frames`), the regions run through the whole
/// input with the session's `Builder` fed to its methods. The lab times it
/// beside the session for what the pauses cost. Two things are the batch's
/// own, not the session's: the end is the end of input after the last token,
/// so an event that waits for the synthetic `</` (a run at the end, a
/// child's end tag at the end) is not made and the grammar refuses there;
/// and the builder is not told of the tokens as they are shifted, the batch
/// having no hook for it, so a finding's `<` or `</` is not placed here.
/// On a valid document the events are the session's.
#[doc(hidden)]
pub fn batch_frames<'i>(input: &'i str, max_depth: u32) -> Built<'i> {
    let (spans, kinds) = batch_tokens(input);
    batch_frames_tokens(input, &spans, &kinds, max_depth)
}

/// [`batch_frames`] over tokens lexed already ([`batch_tokens`]): the walk
/// alone, for a number with the lexing left out.
#[doc(hidden)]
pub fn batch_frames_tokens<'i>(input: &'i str, spans: &[(u32, u32)], kinds: &[u8], max_depth: u32) -> Built<'i> {
    let mut builder = Builder::new(input, max_depth);
    let result = semantics::__parso_parse_tokens_frames(input, spans, kinds, &mut builder).map_err(error);
    Built { events: builder.events.into(), result }
}

/// [`batch_frames`] over the public LR batch (`semantics::parse_tokens`): the
/// LR walk's reductions over the fold's storage, the same `Builder` fed to
/// its methods, with the same two differences from the session.
#[doc(hidden)]
pub fn batch_lr<'i>(input: &'i str, max_depth: u32) -> Built<'i> {
    let (spans, kinds) = batch_tokens(input);
    batch_lr_tokens(input, &spans, &kinds, max_depth)
}

/// [`batch_lr`] over tokens lexed already ([`batch_tokens`]).
#[doc(hidden)]
pub fn batch_lr_tokens<'i>(input: &'i str, spans: &[(u32, u32)], kinds: &[u8], max_depth: u32) -> Built<'i> {
    let mut builder = Builder::new(input, max_depth);
    let result = semantics::parse_tokens(input, spans, kinds, &mut builder).map_err(error);
    Built { events: builder.events.into(), result }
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
/// cursor it was made at. One is a stop an event. Measured on the corpora,
/// two saves half the re-entry, a fortieth of an event's time, and more
/// saves no more: the rest is the walk's own work an event.
pub(crate) const COMMIT_BUDGET: u32 = 2;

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
    /// The tokens' kinds, the session's to give.
    kinds: Vec<u8>,
    /// Where each token starts, the kinds' own: the reader's next token is
    /// the first to start at or after its cursor, wherever the walk stands.
    starts: Vec<usize>,
    /// The commits a step makes before it stops.
    budget: u32,
    /// The cursor of each event the builder holds, in its order: where the
    /// walk stood as the event was committed.
    cursors: VecDeque<usize>,
    /// The last step's commits' positions, read off the walk before their
    /// cursors are placed: its buffer, kept.
    taken: Vec<u32>,
    /// The cursor of the event handed over last, while no verdict was.
    event_cursor: Option<usize>,
    /// The end or the refusal was handed over: the cursor is the walk's at it.
    verdict_returned: bool,
    /// The root's end tag's `>`, where there is one: the walk is given up to
    /// it and no further before the token after it is looked at, which is
    /// no epilog's where the root is closed.
    root_end: Option<usize>,
    /// The scanner's refusal where it made one.
    lexing: Option<Error>,
    /// A run is the last token and the scanner refused after it: the walk
    /// looked past the run to the refusal and made no event of it.
    run_at_scanner: bool,
    /// An action waits for a token after the last one.
    flush: bool,
    phase: Phase,
    /// The refusal once made: said after the events before it, and again
    /// whatever is asked after.
    error: Option<Error>,
    /// The epilog's refusal stands in for the grammar's until the end tag's
    /// own finding is made, where it has one.
    epilog: bool,
    /// Where the cursor stood when the walk refused, or was accepted: the
    /// walk's, since the session's own position is a lookahead's.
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
        // The walk's tokens, and the scanner's refusal where it made one.
        let (mut spans, kinds, lexing) = tokens_of(input);
        // The last token, if any, says whether the walk would end between
        // events with an event made that waits for a token here: a child's
        // end tag, or a run. Each is an action of more than one symbol,
        // which reduces on the token after it; the one-symbol ones
        // (`@start` on its `>`, `@empty` on its `/>`, a comment, CDATA or a
        // processing instruction) the walk reduces as their token is
        // shifted, whatever stands after it.
        let last = kinds.last().copied();
        let run_at_scanner = last.is_some_and(run_piece) && lexing.is_some();
        if last.is_some_and(|k| matches!(xmllex::kind_of(k as usize), K::End | K::Text | K::Entity)) {
            // The synthetic `</`'s span, empty at the end: a reduction over
            // it finds the input's end, and the grammar's refusal names no
            // byte of its own.
            spans.push((input.len() as u32, input.len() as u32));
        }
        // The root's `>`: the end tag that brings the depth back to nothing.
        let mut depth = 0usize;
        let mut root_end = None;
        for (at, &kind) in kinds.iter().enumerate() {
            match xmllex::kind_of(kind as usize) {
                K::Open => depth = 1,
                K::Child => depth += 1,
                K::Empty => depth = depth.saturating_sub(1),
                K::End => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        root_end = Some(at);
                        break;
                    }
                }
                _ => {}
            }
        }
        let starts = spans.iter().take(kinds.len()).map(|&(from, _)| from as usize).collect();
        Session {
            input,
            kinds,
            starts,
            budget: budget.max(1),
            cursors: VecDeque::new(),
            taken: Vec::new(),
            event_cursor: None,
            verdict_returned: false,
            root_end,
            lexing,
            run_at_scanner,
            flush: false,
            phase: Phase::Tokens,
            error: None,
            epilog: false,
            cursor: None,
            builder: Builder::new(input, max_depth),
            parser: semantics::Parser::owned_told(input, spans, |b: &mut Builder<'i>, kind, start| b.shifted(kind, start as usize)),
        }
    }

    /// The next event; `None` once the document is read; the walk's refusal
    /// once made, said again whatever is asked after it. The events made
    /// before a refusal come first, one a call, each with the cursor it was
    /// made at.
    pub(crate) fn next_event(&mut self) -> Result<Option<Event<'i>>, Error> {
        loop {
            if let Some(e) = self.builder.events.pop_front() {
                if let Some(at) = self.cursors.pop_front() {
                    self.event_cursor = Some(at);
                }
                return Ok(Some(e));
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

    /// Where the reader's cursor stands: after an event, where the walk
    /// stood as it was committed; the next token's start before any, the
    /// input's end after the last, where the scanner refused once it did;
    /// once the end or a refusal was said, where the walk stood at it. The
    /// walk's own position is a lookahead's, a batch of events past the one
    /// handed over; this is the reader's, and what a reader's errors are
    /// placed by.
    pub(crate) fn byte_offset(&self) -> usize {
        match (self.verdict_returned, self.event_cursor) {
            (true, _) => self.cursor.unwrap_or_else(|| self.cursor_now()),
            (false, Some(at)) => at,
            (false, None) => self.cursor_now(),
        }
    }

    /// The document's bytes from `at` on, the walk holding them whole:
    /// what [`EventSource::source_from`](crate::EventSource::source_from)
    /// answers for this walk, `None` where `at` is past the end.
    pub(crate) fn source_from(&self, at: usize) -> Option<&str> {
        self.input.get(at..)
    }

    /// Moves past a text run that's only literal whitespace: the run's
    /// event is pulled and dropped. `&#32;` was written on purpose, so a
    /// run with a reference in it stays, as one that says anything.
    pub(crate) fn skip_blank(&mut self) -> Result<(), Error> {
        // The run may be made already, held with its cursor ahead of the
        // walk's position: a run of one literal blank piece is the walk's
        // blank run, dropped as the walk drops it, its cursor the reader's;
        // one with a reference in it stays, as it does there; any other
        // event held is left for the next call, a refusal with it said after.
        if let Some(event) = self.builder.events.front() {
            if let Event::Text(Cow::Borrowed(text)) = event {
                if crate::typed::is_blank(text) {
                    self.builder.events.pop_front();
                    if let Some(at) = self.cursors.pop_front() {
                        self.event_cursor = Some(at);
                    }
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
        // The reader's next token: the walk stands at it where it stopped at
        // the event's commit, and ahead of it where the step went on to ask
        // for more tokens; the cursor of the event handed over last says it.
        let at = match self.event_cursor {
            Some(cursor) => self.starts.partition_point(|&start| start < cursor),
            None => self.parser.position(),
        };
        let Some(&kind) = self.kinds.get(at) else {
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
        // A reference after the blank text is part of the same run.
        if matches!(self.kinds.get(at + 1), Some(&k) if matches!(xmllex::kind_of(k as usize), K::Entity)) {
            return Ok(());
        }
        // The run's event is the next one, pulled and dropped. The walk
        // takes the run without a look past it, so a refusal at that look —
        // the scanner's, where the run ends the tokens — is the next
        // pull's to say, kept as it is.
        match self.next_event() {
            Ok(Some(Event::Text(_))) | Ok(Some(_)) | Ok(None) | Err(_) => Ok(()),
        }
    }

    /// The walk's cursor from the session's position: the token it looks
    /// at, or where the tokens end.
    fn cursor_now(&self) -> usize {
        self.at_or_end(self.parser.position())
    }

    fn span_start(&self, at: usize) -> Option<usize> {
        self.parser.span_at(at).map(|(from, _)| from as usize)
    }

    /// A token's start, or where the tokens end: the scanner's refusal
    /// where it made one, the input's end elsewhere. The synthetic `</`'s
    /// span is no token's, so past the last kind is the end, whatever the
    /// spans hold there.
    fn at_or_end(&self, at: usize) -> usize {
        if at >= self.kinds.len() {
            return self.end_offset();
        }
        self.span_start(at).unwrap_or_else(|| self.end_offset())
    }

    /// Where the tokens end: the scanner's refusal where it made one, the
    /// input's end elsewhere.
    fn end_offset(&self) -> usize {
        self.lexing.as_ref().and_then(|e| e.offset()).unwrap_or(self.input.len())
    }

    /// One step of the walk: the tokens from where it stands given as a
    /// slice, the end after them, or the walk gone on from a stop.
    fn step(&mut self) {
        let at = self.parser.position();
        let closing = [xmllex::K_Closing];
        let (given, eof) = match self.phase {
            Phase::Tokens if at < self.kinds.len() => {
                // The root's `>` is taken and the token after it is no
                // epilog's: refused before the walk is given it.
                if Some(at) == self.root_end.map(|r| r + 1)
                    && root_closed(&self.builder, self.builder.last, self.kinds[at])
                {
                    self.root_closed(self.kinds[at]);
                    return;
                }
                let upto = self.root_end.filter(|r| at <= *r).map_or(self.kinds.len(), |r| r + 1);
                (&self.kinds[at..upto], false)
            }
            Phase::Tokens => {
                {
                    // `@end` reduces on what follows the element: at the
                    // root that is the end, in content it is not, so a
                    // child's end tag at the end waits for a token where the
                    // walk, which emitted the end tag on its `>`, looks no
                    // further. A run's action waits for what ends the run;
                    // the walk looks past the run before it emits, so at a
                    // clean end the run is its event, and at the scanner's
                    // refusal it is not, though its finding is made.
                    self.flush = match self.builder.last.map(|k| xmllex::kind_of(k as usize)) {
                        Some(K::End) => self.builder.stack.len() >= 2,
                        Some(K::Text | K::Entity) => true,
                        _ => false,
                    };
                    self.phase = if self.flush { Phase::Flush } else { Phase::End };
                    return;
                }
            }
            // The synthetic `</`, its span empty at the end of the input.
            Phase::Flush => (&closing[..], false),
            Phase::End => (&self.kinds[self.kinds.len()..], true),
            Phase::Done => return,
        };
        // The synthetic `</` is no token of the input: the last token read
        // stays the one before it, and no end tag is being read.
        let before = (self.builder.last, self.builder.closing_at);
        let said = match self.parser.advance_kinds(given, eof, self.budget, &mut self.builder) {
            Progress::NeedInput => Ok(Progress::NeedInput),
            Progress::Output => Ok(Progress::Output),
            Progress::Finished => Ok(Progress::Finished),
            Progress::Error => Err(self.parser.take_error()),
        };
        if self.phase == Phase::Flush {
            (self.builder.last, self.builder.closing_at) = before;
        }
        // Each commit of the step, where the walk stood as it was made: the
        // cursor of the event it made, in the builder's order.
        self.taken.clear();
        self.taken.extend(self.parser.committed());
        for &at in &self.taken {
            self.cursors.push_back(self.at_or_end(at as usize));
        }
        let committed = self.taken.len();
        match self.phase {
            Phase::Tokens => match said {
                Ok(Progress::Finished) => self.accepted(),
                Ok(_) => {}
                // The grammar refused the token at its position, which the
                // walk had taken as it read the event: its cursor is past it.
                Err(e @ semantics::Error::Syntax(_)) => {
                    let cursor = self.at_or_end(self.parser.position() + 1);
                    self.refused(error(e), cursor);
                }
                // An action's finding: the walk had read up to the token
                // before the one at the position, which is its cursor.
                Err(e @ semantics::Error::Semantic(_)) => {
                    let cursor = self.walk_cursor();
                    self.refused(error(e), cursor);
                }
            },
            Phase::Flush => {
                // The run's text before the scanner's refusal is no event of
                // the walk's, though the end let the action run over it:
                // its finding is kept, what it made is dropped — the run's
                // event alone, whatever the step went on to say.
                if self.run_at_scanner && committed > 0 {
                    self.drop_run();
                }
                match said {
                    Ok(Progress::Output) => {}
                    Ok(Progress::NeedInput) => self.phase = Phase::End,
                    Ok(_) => self.settle(said),
                    // An action's own refusal is the walk's; the grammar's
                    // refusal of the `</` is not what the walk says.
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

    /// The run the scanner's refusal cut off: the event its action made at
    /// the synthetic `</`, the last made, with its cursor.
    fn drop_run(&mut self) {
        self.builder.events.pop_back();
        self.cursors.pop_back();
    }

    /// The root's end tag is read and the token of `kind` after it is no
    /// epilog's: the walk emitted the end tag on the `>` — or refused its
    /// name there, which is the end tag's own finding — and refuses the
    /// token. `@end` reduces on what follows the element, which at the root
    /// is the epilog's or the end, so the end is fed in the token's place to
    /// let it run; the walk's word for the epilog stands as the refusal
    /// unless the end tag's own finding is made.
    fn root_closed(&mut self, kind: u8) {
        let (from, to) = self.parser.span_at(self.parser.position()).expect("a kind has a span");
        let text = &self.input[from as usize..to as usize];
        self.error = Some(Error::at(from as usize, crate::syntax::refused(crate::syntax::Place::Epilog, kind, text)));
        self.epilog = true;
        self.phase = Phase::End;
    }

    /// The walk's cursor where an action's finding was made: the token the
    /// action's production ended before, which the walk had read up to —
    /// save `@opened`, whose finding the walk made after the `>` too.
    fn walk_cursor(&self) -> usize {
        self.at_or_end(self.parser.position() + usize::from(self.builder.opened_refused))
    }

    /// The walk refused, its cursor the walk's own at that; the refusal is
    /// said after the events before it, and again whatever is asked after.
    fn refused(&mut self, e: Error, cursor: usize) {
        self.cursor = Some(cursor);
        self.error = Some(e);
        self.phase = Phase::Done;
    }

    /// The walk stood at the input's end, its cursor there.
    fn accepted(&mut self) {
        self.cursor = Some(self.input.len());
        self.phase = Phase::Done;
    }

    /// The end given and every stop gone on from: the walk's verdict, which
    /// is the epilog's refusal where it stands, else the scanner's refusal
    /// once the scanner made one (an action's own finding before it kept),
    /// else the grammar's — said as the walk says the end between events,
    /// the element left open or the end before any element.
    fn settle(&mut self, said: Result<Progress, semantics::Error<Error>>) {
        let finding = match &said {
            Err(semantics::Error::Semantic(e)) => Some(e.clone()),
            _ => None,
        };
        let last = self.builder.last;
        let found = finding.is_some();
        let refused = if self.epilog {
            finding.or_else(|| self.error.take())
        } else {
            match &self.lexing {
                Some(lex) => finding.or_else(|| Some(lex.clone())),
                None => match said {
                    Ok(_) => None,
                    Err(semantics::Error::Semantic(e)) => Some(e),
                    Err(semantics::Error::Syntax(e)) => {
                        let at = self.input.len();
                        Some(if between(last) { self.builder.at_eof(at).unwrap_or(e) } else { e })
                    }
                },
            }
        };
        // The walk's cursor at its end. An action's finding: the walk had
        // read up to the token the action's production ended before, which
        // is its cursor ([`Self::walk_cursor`]). The epilog's refusal: the
        // walk took the junk token as it read the event, so its cursor is
        // past it; where the end tag's own finding was made instead, that
        // is the finding's cursor. The scanner's refusal: its offset. The
        // grammar's at the end: the input's end.
        self.cursor = Some(match (&refused, self.epilog) {
            (Some(_), true) if found => self.at_or_end(self.parser.position()),
            (Some(_), true) => self.at_or_end(self.parser.position() + 1),
            (Some(e), false) if self.lexing.as_ref().is_some_and(|l| l == e) => self.end_offset(),
            (Some(_), false) if found => self.walk_cursor(),
            _ => self.input.len(),
        });
        self.phase = Phase::Done;
        if let Some(e) = refused {
            self.error = Some(e);
        }
    }
}

/// The walk's tokens: the emitted scanner's, or the byte engine's up to where
/// it refused, with that refusal; the end's marker left off both buffers.
fn tokens_of(input: &str) -> (Vec<(u32, u32)>, Vec<u8>, Option<Error>) {
    let batch = tokens(input);
    let mut cur = Reader::over(batch);
    while cur.peek().is_some() {
        cur.bump();
    }
    let lexing = cur.is_done().err();
    let (mut spans, mut kinds) = cur.lexer_mut().take_buffers();
    spans.pop();
    kinds.pop();
    (spans, kinds, lexing)
}

/// The session's word for a refusal as the walk's error type.
fn error(e: semantics::Error<Error>) -> Error {
    match e {
        semantics::Error::Semantic(e) | semantics::Error::Syntax(e) => e,
    }
}

/// Whether the root element's end tag is the last thing read, its `>` the
/// last token shifted, and the token of `kind` after it is no epilog's:
/// the walk read the end tag on that `>` — its event made, or its name
/// refused, which is the end tag's own finding — and refuses the next
/// token, where `@end` reduces on what follows the element, and at the
/// root that is the epilog's or the end. The root is still on the stack
/// after its end tag's `>`, `@end` being what pops it.
fn root_closed(state: &Builder<'_>, last: Option<u8>, kind: u8) -> bool {
    last.is_some_and(|k| matches!(xmllex::kind_of(k as usize), K::End))
        && state.stack.len() == 1
        && !matches!(xmllex::kind_of(kind as usize), K::TopComment | K::TopPI)
}

/// Whether a kind is a piece of a run, whose event the walk makes only
/// once it has looked at what follows it.
fn run_piece(kind: u8) -> bool {
    matches!(xmllex::kind_of(kind as usize), K::Text | K::Entity)
}

/// Whether the walk, its last token of `kind`, stands between events: the
/// token completed an event, and the end of the input is its `at_eof`'s.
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
    /// The events made and not yet taken: one a call takes, so at most
    /// the one an action just made stands here.
    events: VecDeque<Event<'i>>,
    /// Open elements: the name, and where its `<` stands.
    stack: Vec<(&'i str, usize)>,
    depth: u32,
    /// The attributes of the tag being read, in document order.
    attrs: Vec<Attr<'i>>,
    /// What `@opened` read, for `@start` or `@empty` to emit.
    opened: Option<(&'i str, Vec<Attr<'i>>)>,
    /// `@opened` refused: its finding the walk made after the `>`, where
    /// the others it made at the token before.
    opened_refused: bool,
    seen_root: bool,
    /// Where the `<` of the tag being read and the `</` of the end tag
    /// being read stand: the driver's, a span omitting both.
    open_at: usize,
    closing_at: usize,
    /// The kind of the last token the walk took.
    last: Option<u8>,
}

impl<'i> Builder<'i> {
    fn new(input: &'i str, max_depth: u32) -> Self {
        Builder {
            input,
            max_depth,
            events: VecDeque::new(),
            stack: Vec::new(),
            depth: 0,
            attrs: Vec::new(),
            opened: None,
            opened_refused: false,
            seen_root: false,
            open_at: 0,
            closing_at: 0,
            last: None,
        }
    }

    /// A token shifted, where its span is one a check's offset needs.
    fn shifted(&mut self, kind: u8, start: usize) {
        self.last = Some(kind);
        match xmllex::kind_of(kind as usize) {
            K::Open | K::Child => self.open_at = start,
            K::Closing => self.closing_at = start,
            _ => {}
        }
    }

    /// The walk's word for the end of the input, between events.
    fn at_eof(&self, at: usize) -> Option<Error> {
        if let Some(&(name, open_at)) = self.stack.last() {
            return Some(Error::unclosed(at, format!("element `{name}`"), Some(open_at..open_at + 1 + name.len())));
        }
        (!self.seen_root).then(|| Error::unexpected(at, ["an element"], None))
    }

    /// A processing instruction's event, or the walk's refusal of one of no target.
    fn pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        match checks::pi_parts(&text[2..text.len() - 2]) {
            Some((target, data)) => {
                self.events.push_back(Event::PI { target, data });
                Ok(())
            }
            None => Err(Error::at(span.range().start, checks::no_pi_target())),
        }
    }

    /// A run's text: its first piece, then the rest in input order (the
    /// list is back to front, as the reductions come), a reference decoded
    /// and text as it is. One literal piece and no more is the input's bytes.
    fn text_of(&self, first: &'i str, entity: bool, more: Vec<(&'i str, bool)>) -> Result<Cow<'i, str>, Error> {
        if !entity && more.is_empty() {
            return Ok(Cow::Borrowed(first));
        }
        let mut out = String::with_capacity(first.len() + more.iter().map(|piece| piece.0.len()).sum::<usize>());
        self.piece(&mut out, first, entity)?;
        for &(text, entity) in more.iter().rev() {
            self.piece(&mut out, text, entity)?;
        }
        Ok(Cow::Owned(out))
    }

    fn piece(&self, out: &mut String, text: &'i str, entity: bool) -> Result<(), Error> {
        if entity {
            let at = text.as_ptr() as usize - self.input.as_ptr() as usize;
            out.push(expand_entity(text, at)?);
        } else {
            out.push_str(text);
        }
        Ok(())
    }
}

impl<'i> semantics::Semantics<'i> for Builder<'i> {
    type Error = Error;
    type Document = ();
    type Prolog = ();
    type Misc = ();
    type Mitem = ();
    type Doctype = ();
    type Docitems = ();
    type Docitem = ();
    type Subitems = ();
    type Subitem = ();
    type Element = ();
    type Child = ();
    type Tag = ();
    type Opened = ();
    type Close = ();
    type Start = ();
    type Empty = ();
    type End = ();
    type Attrs = ();
    type Attr = ();
    /// The attribute's name, which `@dup` looked at, for `attr` to pair with its value.
    type Dup = &'i str;
    /// The value decoded, as the walk decodes it once the name is read.
    type Value = Cow<'i, str>;
    type Content = ();
    type After = ();
    /// A run's pieces after its first, back to front, each with whether it is a reference.
    type More = Vec<(&'i str, bool)>;
    type RunText = ();
    type RunEntity = ();
    type Markup = ();

    fn document_document(&mut self, _span: Span, _misc: (), _prolog: (), _element: (), _rest: ()) -> Result<(), Error> {
        Ok(())
    }

    fn prolog_none(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn prolog_doctyped(&mut self, _span: Span, _doctype: (), _misc: ()) -> Result<(), Error> {
        Ok(())
    }

    fn misc_nil(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn misc_cons(&mut self, _span: Span, _mitem: (), _misc: ()) -> Result<(), Error> {
        Ok(())
    }

    fn mitem_comment(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.events.push_back(Event::Comment(&text[4..text.len() - 3]));
        Ok(())
    }

    fn mitem_pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        self.pi(span, text)
    }

    fn doctype_doctype(&mut self, _span: Span, _docitems: ()) -> Result<(), Error> {
        Ok(())
    }

    fn docitems_nil(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn docitems_cons(&mut self, _span: Span, _docitem: (), _docitems: ()) -> Result<(), Error> {
        Ok(())
    }

    fn docitem_text(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn docitem_dq(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn docitem_sq(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn docitem_subset(&mut self, _span: Span, _subitems: ()) -> Result<(), Error> {
        Ok(())
    }

    fn subitems_nil(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn subitems_cons(&mut self, _span: Span, _subitem: (), _subitems: ()) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_text(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_gt(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_dq(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_sq(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_comment(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_pi(&mut self, _span: Span, _text: &str) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_entity(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_element(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_attlist(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn subitem_notation(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn element_root(&mut self, _span: Span, _tag: ()) -> Result<(), Error> {
        Ok(())
    }

    fn child_child(&mut self, _span: Span, _tag: ()) -> Result<(), Error> {
        Ok(())
    }

    /// The tag's late duplicates are the walk's, found once the tag is read; then the tag waits for its close to say which event it is.
    fn opened(&mut self, _span: Span, name: &'i str, _attrs: ()) -> Result<(), Error> {
        let attrs = std::mem::take(&mut self.attrs);
        if attrs.len() > checks::FIRST {
            if let Some((_, again)) = checks::repeated_late(attrs.iter().map(|a| a.name)) {
                let at = again.as_ptr() as usize - self.input.as_ptr() as usize;
                self.opened_refused = true;
                return Err(Error::at(at, checks::duplicate(again)));
            }
        }
        self.opened = Some((name, attrs));
        Ok(())
    }

    fn tag_tag(&mut self, _span: Span, _opened: (), _close: ()) -> Result<(), Error> {
        Ok(())
    }

    /// The `>` opened the element: the start tag is the walk's, the nesting limit at its `<`, and the element is open.
    fn start(&mut self, _span: Span) -> Result<(), Error> {
        let (name, attrs) = self.opened.take().expect("`@start` follows `@opened`");
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(Error::at(self.open_at, checks::too_deep(self.max_depth)));
        }
        self.stack.push((name, self.open_at));
        self.seen_root = true;
        self.events.push_back(Event::StartTag { name, attrs, self_closing: false });
        Ok(())
    }

    /// The `/>` ended the element as it began: a start tag that closes, opening nothing.
    fn empty(&mut self, _span: Span) -> Result<(), Error> {
        let (name, attrs) = self.opened.take().expect("`@empty` follows `@opened`");
        self.seen_root = true;
        self.events.push_back(Event::StartTag { name, attrs, self_closing: true });
        Ok(())
    }

    /// The end tag's `>` is read: the innermost element closes, its name held to the end tag's, at the `</`.
    fn end(&mut self, _span: Span, _start: (), _content: (), end_name: &'i str) -> Result<(), Error> {
        let (open, _) = self.stack.pop().expect("an end tag is content, so an element is open");
        self.depth -= 1;
        if open != end_name {
            return Err(Error::at(self.closing_at, checks::mismatched(open, end_name)));
        }
        self.events.push_back(Event::EndTag { name: end_name });
        Ok(())
    }

    fn close_pair(&mut self, _span: Span, _end: ()) -> Result<(), Error> {
        Ok(())
    }

    fn close_empty(&mut self, _span: Span, _empty: ()) -> Result<(), Error> {
        Ok(())
    }

    fn attrs_nil(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn attrs_cons(&mut self, _span: Span, _attr: (), _attrs: ()) -> Result<(), Error> {
        Ok(())
    }

    /// The attribute's name is looked for among those before it, before its value is read.
    fn dup(&mut self, span: Span, name: &'i str) -> Result<&'i str, Error> {
        if checks::among_first(&self.attrs, name) {
            return Err(Error::at(span.range().start, checks::duplicate(name)));
        }
        Ok(name)
    }

    fn attr_attr(&mut self, _span: Span, name: &'i str, value: Cow<'i, str>) -> Result<(), Error> {
        self.attrs.push(Attr { name, value });
        Ok(())
    }

    fn value_dq(&mut self, span: Span, text: &'i str) -> Result<Cow<'i, str>, Error> {
        attr_value(text, span.range().start)
    }

    fn value_sq(&mut self, span: Span, text: &'i str) -> Result<Cow<'i, str>, Error> {
        attr_value(text, span.range().start)
    }

    fn content_nil(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn content_text(&mut self, _span: Span, _run: (), _after: ()) -> Result<(), Error> {
        Ok(())
    }

    fn content_entity(&mut self, _span: Span, _run: (), _after: ()) -> Result<(), Error> {
        Ok(())
    }

    fn content_markup(&mut self, _span: Span, _markup: (), _content: ()) -> Result<(), Error> {
        Ok(())
    }

    fn after_nil(&mut self, _span: Span) -> Result<(), Error> {
        Ok(())
    }

    fn after_markup(&mut self, _span: Span, _markup: (), _content: ()) -> Result<(), Error> {
        Ok(())
    }

    fn more_nil(&mut self, _span: Span) -> Result<Vec<(&'i str, bool)>, Error> {
        Ok(Vec::new())
    }

    fn more_text(&mut self, _span: Span, text: &'i str, mut more: Vec<(&'i str, bool)>) -> Result<Vec<(&'i str, bool)>, Error> {
        more.push((text, false));
        Ok(more)
    }

    fn more_entity(&mut self, _span: Span, text: &'i str, mut more: Vec<(&'i str, bool)>) -> Result<Vec<(&'i str, bool)>, Error> {
        more.push((text, true));
        Ok(more)
    }

    /// The run is whole: its text is one event.
    fn run_text(&mut self, _span: Span, text: &'i str, more: Vec<(&'i str, bool)>) -> Result<(), Error> {
        self.events.push_back(Event::Text(self.text_of(text, false, more)?));
        Ok(())
    }

    fn run_entity(&mut self, _span: Span, entity: &'i str, more: Vec<(&'i str, bool)>) -> Result<(), Error> {
        self.events.push_back(Event::Text(self.text_of(entity, true, more)?));
        Ok(())
    }

    fn markup_elem(&mut self, _span: Span, _child: ()) -> Result<(), Error> {
        Ok(())
    }

    fn markup_comment(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.events.push_back(Event::Comment(&text[4..text.len() - 3]));
        Ok(())
    }

    fn markup_cdata(&mut self, _span: Span, text: &'i str) -> Result<(), Error> {
        self.events.push_back(Event::Cdata(&text[9..text.len() - 3]));
        Ok(())
    }

    fn markup_pi(&mut self, span: Span, text: &'i str) -> Result<(), Error> {
        self.pi(span, text)
    }
}
