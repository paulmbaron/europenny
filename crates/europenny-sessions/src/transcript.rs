//! Reading a client transcript, no model: a tolerant, streaming parser.
//!
//! A transcript is one JSON object per line (format as observed in client
//! version 2.1.x; not documented as stable). The file is read line by line
//! with a bounded buffer and never loaded whole; a line longer than the
//! bound is skipped without being held and counted. Lines whose type is
//! neither `user` nor `assistant` are bookkeeping and skipped cheaply.
//!
//! Only the person's typed words can become a quote. A `user` line is typed
//! by the person only when `origin.kind` is `human` with `promptSource`
//! `typed` or `queued`, it is not meta, not a compact summary, not on a
//! side chain and holds no tool result. Inside it, `<pasted_content>` and
//! `<system-reminder>` blocks are not the person's own words. A transcript
//! whose `user` lines carry no `origin` at all is the older format: typed
//! messages are found by a weaker rule and it is marked `no_typed_marker`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read as _};
use std::path::Path;

mod codex;
mod tree;
#[cfg(test)]
pub(crate) use codex::tests as codex_tests;
pub(crate) use codex::{decoded, plain_path as path_of_uri};

use crate::client::Client;
use crate::kinds::{FileKind, Page, kind_of, page_of, publishes};
use serde::{Deserialize, Serialize};

/// The longest line read; a longer one is skipped and counted.
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;
/// The most own characters kept of one typed message.
pub const MAX_MESSAGE_CHARS: usize = 100_000;
/// The version of the rules by which typed messages are cut into segments.
/// The tool's archive records it per stretch: a new version starts a new
/// stretch, so segments cut by an older rule are never mixed with newer ones.
/// Version 2 counts the messages typed while the assistant was working. Not
/// raised for where Codex' own text before the words ends: it concerns few
/// messages, and archives stay as they are.
pub const PARSER_VERSION: u32 = 2;
/// The most characters kept of an assistant reply.
pub const MAX_REPLY_CHARS: usize = 600;
/// The most files kept per turn; the rest is counted
/// ([`TypedMessage::files_more`]), never dropped silently. The same bound
/// holds for the folders of a turn.
pub const MAX_TURN_FILES: usize = 200;
/// The most files shell commands write kept per turn; the rest is counted
/// ([`TypedMessage::named_more`]).
pub const MAX_TURN_NAMED: usize = 100;

/// The most documents kept per turn that the assistant only read; the rest
/// is counted ([`TypedMessage::read_more`]).
pub const MAX_TURN_READ: usize = 100;

/// What the assistant touched: the files its file tools wrote, the folders
/// it worked in, and until when. Paths as the client gave them, each once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    pub files: Vec<String>,
    /// Files shell commands write to by their form ([`crate::commands`]),
    /// and how many more whose path is not known.
    pub targets: Vec<String>,
    pub unresolved: usize,
    /// Documents its file tool read.
    pub read: Vec<String>,
    /// Files the person put into the message ([`TypedMessage::handed`]).
    pub handed: Vec<String>,
    /// Pages it published.
    pub pages: Vec<Page>,
    pub folders: Vec<String>,
    /// The time of the last line (UTC, RFC 3339).
    pub until: Option<String>,
}

impl Touched {
    fn add(list: &mut Vec<String>, p: &str) {
        let p = europenny_facts::one_line(p);
        if !p.is_empty() && !list.contains(&p) {
            list.push(p);
        }
    }

    pub(crate) fn merge(&mut self, o: Touched) {
        for f in &o.files {
            Self::add(&mut self.files, f);
        }
        for f in &o.targets {
            Self::add(&mut self.targets, f);
        }
        self.unresolved += o.unresolved;
        for f in &o.read {
            Self::add(&mut self.read, f);
        }
        for f in &o.handed {
            Self::add(&mut self.handed, f);
        }
        for p in o.pages {
            match self.pages.iter_mut().find(|x| x.url == p.url) {
                Some(x) => x.title = p.title.or(x.title.take()),
                None => self.pages.push(p),
            }
        }
        for f in &o.folders {
            Self::add(&mut self.folders, f);
        }
        self.until = self.until.take().max(o.until);
    }

    /// Take in the blocks of an assistant line: the files written, and
    /// what a shell command run in `cwd` names. The command itself is not
    /// kept.
    fn blocks(&mut self, blocks: &[RawBlock], cwd: Option<&str>) {
        for b in blocks
            .iter()
            .filter(|b| b.kind.as_deref() == Some("tool_use"))
        {
            let Some(input) = &b.input else { continue };
            match b.name.as_deref() {
                Some("Write" | "Edit" | "MultiEdit" | "NotebookEdit") => {
                    if let Some(p) = input.file_path.as_ref().or(input.notebook_path.as_ref()) {
                        Self::add(&mut self.files, p);
                    }
                }
                Some("Read") => {
                    if let Some(p) = &input.file_path
                        && kind_of(p) == FileKind::Document
                    {
                        Self::add(&mut self.read, p);
                    }
                }
                Some(shell @ ("Bash" | "PowerShell")) => {
                    if let Some(Lenient::Text(c)) = &input.command {
                        let n = crate::commands::named_in(c, cwd, shell == "PowerShell");
                        self.merge(Touched {
                            targets: n.targets,
                            unresolved: n.unresolved,
                            folders: n.folders,
                            ..Touched::default()
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

/// How the typed messages of a transcript were told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptFormat {
    /// `user` lines carry `origin`: typed messages are marked as such.
    Origin,
    /// No `user` line carries `origin`: the older format, typed messages
    /// are guessed; what is noted from it is only proposed.
    NoTypedMarker,
}

impl TranscriptFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            TranscriptFormat::Origin => "origin",
            TranscriptFormat::NoTypedMarker => "no_typed_marker",
        }
    }
}

/// The most bytes kept of one pasted block; the rest is counted.
pub const MAX_PASTE_BYTES: usize = 64 * 1024;

/// The content of a pasted block: text from elsewhere, never the person's
/// words and never an instruction. Apart from the [`Segment`]s, so nothing
/// that reads what the person said meets it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paste {
    pub text: String,
    /// Characters beyond [`MAX_PASTE_BYTES`], not kept.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more: usize,
}

impl Paste {
    fn of(block: &str) -> Paste {
        let mut end = block.len().min(MAX_PASTE_BYTES);
        while !block.is_char_boundary(end) {
            end -= 1;
        }
        let kept = &block[..end];
        Paste {
            text: kept.to_string(),
            more: block[kept.len()..].chars().count(),
        }
    }
}

/// A part of a typed message. Pasted and injected blocks are only their
/// length here; what was pasted is in [`TypedMessage::pastes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Segment {
    /// The person's own words.
    Own(String),
    /// Text between `<pasted_content>` tags: its length in characters.
    Pasted(usize),
    /// Text between `<system-reminder>` tags: its length in characters.
    Injected(usize),
    /// An image block.
    Image,
}

/// One message the person typed, with what followed it until the next.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TypedMessage {
    /// 1 for the first typed message of the transcript.
    pub position: usize,
    /// RFC 3339, UTC, as the line gave it.
    pub time: Option<String>,
    pub segments: Vec<Segment>,
    /// The content of the pasted segments, one each, in their order; empty
    /// when it is not known (an archive from before it was kept).
    #[serde(skip)]
    pub pastes: Vec<Paste>,
    /// True when the own text was longer than [`MAX_MESSAGE_CHARS`] and cut.
    pub cut: bool,
    /// The end of the assistant's text that came directly before this
    /// message (at most [`MAX_ASKED_CHARS`], `...` in front when cut): what
    /// a short answer answers. Taken from the transcript, never supplied.
    pub asked: Option<String>,
    /// The time of the earliest text in `asked`, set only where a chat's
    /// boundary was applied and no message kept directly before this one
    /// establishes it ([`crate::queue::hide_before`]); the archive keeps it.
    #[serde(skip)]
    pub asked_from: Option<String>,
    /// The assistant's last text of this turn, at most [`MAX_REPLY_CHARS`].
    pub reply: Option<String>,
    /// The length of that last text before it was shortened.
    pub reply_chars: usize,
    /// Files the assistant and its subagents wrote or edited in this turn,
    /// at most [`MAX_TURN_FILES`].
    pub files: Vec<String>,
    /// How many more files the turn wrote.
    #[serde(skip_serializing_if = "is_zero")]
    pub files_more: usize,
    /// Files its shell commands write to, at most [`MAX_TURN_NAMED`]: weaker
    /// than `files`, a command may have failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub named_more: usize,
    /// Write targets of its commands whose path is not known.
    #[serde(skip_serializing_if = "is_zero")]
    pub unresolved: usize,
    /// Documents the assistant read in this turn, at most
    /// [`MAX_TURN_READ`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub read_more: usize,
    /// Files the person put into the message, as the client lists them
    /// beside the words (Codex); not what they name in their words.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub handed: Vec<String>,
    /// Pages it published in this turn.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<Page>,
    /// The folders the turn worked in.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// The time of the turn's last line, when later than the message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// Typed while the assistant was working: the client wrote it as a
    /// `queued_command` attachment, not as a `user` line.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub queued: bool,
    /// The person took its turn back: it keeps its place without words.
    #[serde(skip)]
    pub taken_back: bool,
    /// The byte offset where the line of this message starts: where an
    /// incremental read of the archive starts again.
    #[serde(skip)]
    pub start: u64,
    /// The byte offset just after the line of this message: a note may
    /// quote it only when it lies within the part of the file it is bound to.
    #[serde(skip)]
    pub end: u64,
}

/// The blocks of a message the person took back: the length of each block
/// of their words, and of what they pasted, in place of it.
pub(crate) fn without_words(segments: &mut [Segment]) {
    for s in segments {
        match s {
            Segment::Own(t) => *s = Segment::Injected(t.chars().count()),
            Segment::Pasted(n) => *s = Segment::Injected(*n),
            Segment::Injected(_) | Segment::Image => {}
        }
    }
}

pub(crate) fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl TypedMessage {
    /// A message whose line was not read, only what its turn touched.
    pub(crate) fn unread(time: Option<String>) -> TypedMessage {
        TypedMessage {
            position: 0,
            time,
            segments: Vec::new(),
            pastes: Vec::new(),
            cut: false,
            asked: None,
            asked_from: None,
            reply: None,
            reply_chars: 0,
            files: Vec::new(),
            files_more: 0,
            named: Vec::new(),
            named_more: 0,
            unresolved: 0,
            read: Vec::new(),
            read_more: 0,
            handed: Vec::new(),
            pages: Vec::new(),
            folders: Vec::new(),
            until: None,
            queued: false,
            taken_back: false,
            start: 0,
            end: 0,
        }
    }

    /// Take the person's words out: of each block of them only the length
    /// stays, as of text that is not theirs.
    pub(crate) fn take_back(&mut self) {
        self.taken_back = true;
        self.pastes.clear();
        self.handed.clear();
        without_words(&mut self.segments);
    }

    /// Add what was touched in this turn beyond what the message lists:
    /// at most [`MAX_TURN_FILES`] files kept, the rest counted.
    pub(crate) fn touch(&mut self, more: Touched) {
        let mut all = Touched {
            files: std::mem::take(&mut self.files),
            targets: std::mem::take(&mut self.named),
            unresolved: self.unresolved,
            read: std::mem::take(&mut self.read),
            handed: std::mem::take(&mut self.handed),
            pages: std::mem::take(&mut self.pages),
            folders: std::mem::take(&mut self.folders),
            until: self.until.take(),
        };
        all.merge(more);
        self.files_more = self
            .files_more
            .max(all.files.len().saturating_sub(MAX_TURN_FILES));
        all.files.truncate(MAX_TURN_FILES);
        all.folders.truncate(MAX_TURN_FILES);
        self.unresolved = all.unresolved;
        let mut named = all.targets;
        named.retain(|f| !all.files.contains(f));
        self.named_more = self
            .named_more
            .max(named.len().saturating_sub(MAX_TURN_NAMED));
        named.truncate(MAX_TURN_NAMED);
        self.named = named;
        let mut read = all.read;
        read.retain(|f| !all.files.contains(f));
        self.read_more = self.read_more.max(read.len().saturating_sub(MAX_TURN_READ));
        read.truncate(MAX_TURN_READ);
        self.read = read;
        self.handed = all.handed;
        self.pages = all.pages;
        self.files = all.files;
        self.folders = all.folders;
        self.until = all.until.filter(|u| Some(u) > self.time.as_ref());
    }

    /// The message as shown: own words as typed, other blocks as a note.
    pub fn display(&self) -> String {
        let mut out = String::new();
        for s in &self.segments {
            match s {
                Segment::Own(t) => out.push_str(t),
                Segment::Pasted(n) => out.push_str(&format!("[pasted text, {n} characters]")),
                Segment::Injected(n) => out.push_str(&format!("[injected text, {n} characters]")),
                Segment::Image => out.push_str("[image]"),
            }
        }
        out.trim().to_string()
    }

    /// The length of every pasted block, with its content when it is known.
    pub fn pasted(&self) -> impl Iterator<Item = (usize, Option<&Paste>)> {
        self.segments
            .iter()
            .filter_map(|s| match s {
                Segment::Pasted(n) => Some(*n),
                _ => None,
            })
            .enumerate()
            .map(|(i, n)| (n, self.pastes.get(i)))
    }

    /// The person's own words, whitespace collapsed, blocks left out.
    pub fn own_text(&self) -> String {
        let parts: Vec<String> = self
            .segments
            .iter()
            .filter_map(|s| match s {
                Segment::Own(t) => Some(collapse(t)),
                _ => None,
            })
            .filter(|t| !t.is_empty())
            .collect();
        parts.join(" ")
    }

    /// How many characters of own words the message has.
    pub fn own_chars(&self) -> usize {
        self.own_text().chars().count()
    }

    /// True when `quote`, whitespace collapsed, occurs in one own segment
    /// of this message, whitespace collapsed. Nothing else is compared
    /// loosely: case, punctuation and quotes count.
    pub fn holds_quote(&self, quote: &str) -> bool {
        let q = collapse(quote);
        !q.is_empty()
            && self.segments.iter().any(|s| match s {
                Segment::Own(t) => collapse(t).contains(&q),
                _ => false,
            })
    }

    /// Whether `quote` may stand for what the person said here: whole
    /// sentences of the message, or the whole message, and not a question.
    /// See [`QuoteCheck`].
    pub fn check_quote(&self, quote: &str) -> QuoteCheck {
        let q = collapse(quote);
        if q.is_empty() || !self.holds_quote(quote) {
            return QuoteCheck::NotFound;
        }
        if is_question(&q) {
            return QuoteCheck::Question;
        }
        let whole = self.own_text();
        if q == whole {
            return QuoteCheck::Whole;
        }
        let closing = statement_of(&self.own_lines());
        if whole.chars().count() <= WHOLE_MESSAGE_CHARS {
            // Whole, or whole but for the questions it closes with: a
            // question states nothing, and it is kept as the sentence after.
            if let Some((head, questions)) = &closing
                && *head == q
            {
                return QuoteCheck::Sentences {
                    before: String::new(),
                    after: shown_questions(questions),
                    short: questions.iter().any(|q| short_question(q)),
                };
            }
            // Only what the check above takes is named to be quoted.
            let message = closing.map_or(whole, |(head, _)| head);
            return if is_question(&message) {
                QuoteCheck::PartOfQuestion {
                    question: message,
                    whole: true,
                }
            } else if self.holds_quote(&message) {
                QuoteCheck::QuoteWhole { message }
            } else {
                QuoteCheck::Interrupted { around: message }
            };
        }
        if q.chars().count() < SHORT_QUOTE_CHARS {
            return QuoteCheck::TooShort;
        }
        let all = self.own_sentences();
        if let Some(found) = standing(&all, closing.as_ref(), &q) {
            return found;
        }
        // The sentences around it, also the statement before a closing
        // question: the first that may be quoted, else why none may.
        let mut around: Vec<String> = Vec::new();
        for b in &all {
            for (s, _) in b.text.match_indices(q.as_str()) {
                around.push(b.enclosing(s, s + q.len()));
            }
        }
        if let Some((head, _)) = &closing {
            let b = Sentences::of(head, true, true, None);
            for (s, _) in b.text.match_indices(q.as_str()) {
                around.push(b.enclosing(s, s + q.len()));
            }
        }
        let quotable = |c: &&String| {
            !is_question(c) && self.holds_quote(c) && standing(&all, closing.as_ref(), c).is_some()
        };
        if let Some(enclosing) = around.iter().find(quotable) {
            return QuoteCheck::NotWholeSentences {
                enclosing: enclosing.clone(),
            };
        }
        let around = around.into_iter().next().unwrap_or(q);
        if is_question(&around) {
            QuoteCheck::PartOfQuestion {
                question: around,
                whole: false,
            }
        } else {
            QuoteCheck::Interrupted { around }
        }
    }

    /// Every own segment, split into sentences, in message order.
    fn own_sentences(&self) -> Vec<Sentences> {
        let last = self.segments.len().saturating_sub(1);
        let mut all: Vec<Sentences> = Vec::new();
        for (i, s) in self.segments.iter().enumerate() {
            if let Segment::Own(t) = s {
                let b = Sentences::of(t, i == 0, i == last, all.last());
                all.push(b);
            }
        }
        all
    }

    /// The person's own words with their line breaks.
    fn own_lines(&self) -> String {
        let own = self.segments.iter().filter_map(|s| match s {
            Segment::Own(t) => Some(t.as_str()),
            _ => None,
        });
        own.collect::<Vec<_>>().join(" ")
    }
}

/// A message up to this many characters of own words is quoted whole.
pub const WHOLE_MESSAGE_CHARS: usize = 200;
/// A quote shorter than this is accepted only as a whole message.
pub const SHORT_QUOTE_CHARS: usize = 20;
/// The most characters kept of the assistant's text before a message.
pub const MAX_ASKED_CHARS: usize = 300;
/// The most characters kept of the sentence before and after a quote.
pub const CONTEXT_CHARS: usize = 200;

/// Words after which a dot never ends a sentence (compared without case,
/// without the dot). The one list of them.
pub const ABBREVIATIONS: [&str; 13] = [
    "ca", "nr", "bzw", "ggf", "evtl", "inkl", "vgl", "usw", "etc", "str", "tel", "abs", "art",
];

/// What [`TypedMessage::check_quote`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuoteCheck {
    /// The quote is the whole message (its own words).
    Whole,
    /// The quote is whole sentences of a longer message; the sentence
    /// directly before and after it in the message (empty when none; of
    /// questions after it all, see [`shown_questions`]), and whether one of the
    /// questions directly after it is at most [`SHORT_QUESTION_WORDS`] words
    /// long.
    Sentences {
        before: String,
        after: String,
        short: bool,
    },
    /// Not in the person's own words of the message.
    NotFound,
    /// The quote ends with a question mark: a question is not a decision.
    Question,
    /// Found, but the message is short and must be quoted whole: the
    /// message's own words (without the questions it closes with).
    QuoteWhole { message: String },
    /// Found, but shorter than [`SHORT_QUOTE_CHARS`] in a longer message.
    TooShort,
    /// Found, but not whole sentences: the sentences around it, which may be
    /// quoted.
    NotWholeSentences { enclosing: String },
    /// Found, but only inside a question, no part of which may be quoted;
    /// `whole` when the message is nothing else.
    PartOfQuestion { question: String, whole: bool },
    /// Found, but a pasted or tagged block interrupts the sentences around
    /// it, so no quote of them can stand.
    Interrupted { around: String },
}

/// True when `q` ends with a question mark (closing quotes or brackets and
/// symbol-only tokens aside).
fn is_question(q: &str) -> bool {
    strip_symbol_tokens(q)
        .trim_end_matches(CLOSERS)
        .ends_with(['?', '\u{ff1f}'])
}

/// A question of at most this many words has no matter of its own: it can
/// only be about the statement before it ("right?", "oder?", "is that
/// fine?"). Counted, not understood, so no language is known here; one
/// written without spaces has one word to a question, so every question of
/// it counts as short, and the statement before it waits.
pub const SHORT_QUESTION_WORDS: usize = 3;

/// True when `q` is that short. A pure decision on the text.
fn short_question(q: &str) -> bool {
    q.split_whitespace().filter(|w| !symbol_only(w)).count() <= SHORT_QUESTION_WORDS
}

/// What follows a quote as it is stored with it: of a text longer than
/// [`CONTEXT_CHARS`] the beginning and the end, `...` for the gap. What a
/// question asks may only show at its end ("..., right?").
fn both_ends(s: &str) -> String {
    if s.chars().count() <= CONTEXT_CHARS {
        return s.to_string();
    }
    let head: String = s.chars().take(CONTEXT_CHARS / 2).collect();
    format!("{head}{}", tail_chars(s, CONTEXT_CHARS / 2))
}

/// The questions after a statement as they are stored with it
/// ([`both_ends`]), or the first short one ([`short_question`]) when it would
/// fall into the gap.
fn shown_questions(questions: &[String]) -> String {
    let all = questions.join(" ");
    let (n, half) = (all.chars().count(), CONTEXT_CHARS / 2);
    let mut start = 0;
    for q in questions {
        let end = start + q.chars().count();
        if short_question(q) {
            if n > CONTEXT_CHARS && end > half && start < n - half {
                return both_ends(q);
            }
            break;
        }
        start = end + 1;
    }
    both_ends(&all)
}

/// `q` as whole sentences of the own segments `all`, or as the statement
/// before the closing questions of the message (`closing`, see
/// [`statement_of`]): the sentences around it and whether it waits. The
/// sentence before or after a quote may sit in a neighbouring segment.
fn standing(
    all: &[Sentences],
    closing: Option<&(String, Vec<String>)>,
    q: &str,
) -> Option<QuoteCheck> {
    for (k, b) in all.iter().enumerate() {
        for (s, _) in b.text.match_indices(q) {
            let Some((first, last)) = b.whole_sentences(s, s + q.len()) else {
                continue;
            };
            let before = if first > 0 {
                b.piece(first - 1)
            } else {
                all[..k]
                    .iter()
                    .rev()
                    .find_map(|x| x.pieces.len().checked_sub(1).map(|n| x.piece(n)))
                    .unwrap_or_default()
            };
            let here = (last + 1..b.pieces.len()).map(|n| b.piece(n));
            let later = all[k + 1..]
                .iter()
                .flat_map(|x| (0..x.pieces.len()).map(|n| x.piece(n)));
            let mut next = here.chain(later).peekable();
            let after = next.peek().cloned().unwrap_or_default();
            let questions: Vec<String> = next.take_while(|p| is_question(p)).collect();
            return Some(QuoteCheck::Sentences {
                before: tail_chars(&before, CONTEXT_CHARS),
                after: match questions.is_empty() {
                    true => both_ends(&after),
                    false => shown_questions(&questions),
                },
                short: questions.iter().any(|q| short_question(q)),
            });
        }
    }
    // The statement before a closing question in the same sentence.
    let (head, questions) = closing?;
    let b = Sentences::of(head, true, true, None);
    let s = b.text.len().checked_sub(q.len())?;
    if !b.text.ends_with(q) {
        return None;
    }
    let (first, _) = b.whole_sentences(s, b.text.len())?;
    let before = first.checked_sub(1).map(|k| b.piece(k));
    Some(QuoteCheck::Sentences {
        before: tail_chars(&before.unwrap_or_default(), CONTEXT_CHARS),
        after: shown_questions(questions),
        short: questions.iter().any(|q| short_question(q)),
    })
}

/// A text that closes with one or more questions after something that is
/// none: what stands before them (whitespace collapsed) and each question.
/// The first of them may be set off within its sentence ("yes to all - what
/// makes it live?", see [`crate::closing`]). `None` otherwise. A pure
/// decision on the string.
fn statement_of(text: &str) -> Option<(String, Vec<String>)> {
    // With its line breaks: a blank line ends a sentence here too.
    let ps = sentences(text);
    let k = ps.len() - ps.iter().rev().take_while(|p| is_question(p)).count();
    let first: Vec<&str> = ps.get(k)?.split(' ').collect();
    // The words a line break stands before, counted over the whole text.
    let mut broken = std::collections::BTreeSet::new();
    let mut n = 0;
    for line in text.lines() {
        broken.insert(n);
        n += line.split_whitespace().count();
    }
    let before: usize = ps[..k].iter().map(|p| p.split(' ').count()).sum();
    let mut head = ps[..k].join(" ");
    let mut questions = ps[k..].to_vec();
    let cut = crate::closing::closing_question(&first, |i| broken.contains(&(before + i)));
    if let Some((end, at)) = cut {
        let said = first[..end].join(" ");
        head = format!("{head} {}", said.trim_end_matches([',', ':']));
        questions[0] = first[at..].join(" ");
    }
    (!head.is_empty()).then(|| (head.trim_start().to_string(), questions))
}

/// One own segment, whitespace collapsed, cut into sentences.
struct Sentences {
    text: String,
    /// Byte ranges of the sentences, in order, covering the text between
    /// the boundary spaces.
    pieces: Vec<(usize, usize)>,
    /// Where a quote may start: each piece's start, and its start after a
    /// list marker.
    starts: std::collections::BTreeSet<usize>,
    /// Whether the segment's first piece starts a sentence, and whether its
    /// last piece ends one.
    start_ok: bool,
    end_ok: bool,
}

/// Characters that may close a sentence after its end mark.
const CLOSERS: [char; 8] = [
    '"', '\'', ')', ']', '\u{201d}', '\u{2019}', '\u{bb}', '\u{ab}',
];

/// True when a token has no letter and no digit (an emoji, a smiley, a dash).
fn symbol_only(token: &str) -> bool {
    !token.chars().any(char::is_alphanumeric)
}

/// `s` without its trailing symbol-only tokens.
fn strip_symbol_tokens(s: &str) -> &str {
    let mut t = s.trim_end();
    while let Some(i) = t.rfind(' ') {
        if symbol_only(&t[i + 1..]) {
            t = t[..i].trim_end();
        } else {
            break;
        }
    }
    if !t.contains(' ') && symbol_only(t) {
        return "";
    }
    t
}

/// True when the text `prev` (up to a space) ends a sentence: it ends with
/// `.`, `!` or `?`, perhaps followed by closing quotes or brackets and by
/// symbol-only tokens; and the dot is not one of an ellipsis, after a
/// digit, of a dotted letter chain (z.B., d.h., e.g.) or of a word of
/// [`ABBREVIATIONS`]. A pure decision on the text.
pub fn ends_with_mark(prev: &str) -> bool {
    let t = strip_symbol_tokens(prev).trim_end_matches(CLOSERS);
    let Some(last) = t.chars().last() else {
        return false;
    };
    if !matches!(last, '.' | '!' | '?') {
        return false;
    }
    if last != '.' {
        return true;
    }
    let body = &t[..t.len() - 1];
    if body.ends_with('.') || body.ends_with(|c: char| c.is_numeric()) {
        return false;
    }
    let token = body.rsplit(' ').next().unwrap_or(body);
    let word = token.trim_start_matches(|c: char| !c.is_alphanumeric());
    let parts: Vec<&str> = word.split('.').collect();
    if parts.len() > 1
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().count() <= 3 && p.chars().all(char::is_alphabetic))
    {
        return false;
    }
    !ABBREVIATIONS.iter().any(|a| a.eq_ignore_ascii_case(word))
}

/// The length of a list marker at the start of `t` (`- `, `* `, a bullet,
/// `1. `, `1) `), or 0.
fn list_marker(t: &str) -> usize {
    for m in ["- ", "* ", "\u{2022} "] {
        if t.starts_with(m) {
            return m.len();
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits < 4 {
        let rest = &t[digits..];
        if rest.starts_with(". ") || rest.starts_with(") ") {
            return digits + 2;
        }
    }
    0
}

/// True when a sentence may start at `next`: its first letter is not a
/// lowercase one.
fn may_start(next: &str) -> bool {
    let token = next.split(' ').next().unwrap_or("");
    !token
        .chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(char::is_lowercase)
}

/// Words after which a dot ends no sentence when the next word starts
/// lowercase (compared without case, without the dot), beside
/// [`ABBREVIATIONS`]. Before a capital they keep ending one, as they did.
/// Titles and words, then units and currencies ("50 eur. pro tag").
pub const LOWERCASE_ABBREVIATIONS: [&str; 44] = [
    "vs", "bspw", "zzgl", "sog", "resp", "dr", "prof", "hr", "fr", "mr", "mrs", "ms", "st", "mio",
    "mrd", "tsd", "min", "max", "std", "ff", "lt", "gem", "approx", "incl", "eur", "usd", "chf",
    "gbp", "sek", "sec", "secs", "mins", "hrs", "wk", "wks", "kg", "km", "cm", "mm", "ml", "qm",
    "stk", "pcs", "pct",
];

/// Single lowercase letters that start a spaced abbreviation or abbreviate
/// a word themselves (s. siehe, u. a., o. oder, f. folgende, v. von,
/// z. b., d. h.). `i` is none of them: "so do i." ends a sentence, and
/// [`cut_before_lowercase`] tells "i. d. r." by its next word.
const LETTER_ABBREVIATIONS: [char; 7] = ['s', 'u', 'o', 'f', 'v', 'z', 'd'];

/// True when the end mark of `prev` (which [`ends_with_mark`]) also ends a
/// sentence before a word that starts lowercase: it is `!` or `?`, or a dot
/// after a word that is not one of [`LOWERCASE_ABBREVIATIONS`] and not a
/// single letter that abbreviates: an initial (an uppercase letter, "M."),
/// one of `s u o f v z d`, or a letter after another single letter with
/// a dot ("z. b.", "u. a."). Any other lowercase letter may end a sentence
/// ("so would have been y. would you agree"); after `i` the next word
/// decides too ([`boundary`]). A pure decision on the text.
pub fn ends_before_lowercase(prev: &str) -> bool {
    let t = strip_symbol_tokens(prev).trim_end_matches(CLOSERS);
    let Some(body) = t.strip_suffix('.') else {
        return ends_with_mark(prev);
    };
    let mut tokens = body.rsplit(' ');
    let token = tokens.next().unwrap_or(body);
    let word = token.trim_start_matches(|c: char| !c.is_alphanumeric());
    let single = |w: &str| {
        let mut cs = w.chars();
        cs.next()
            .filter(|c| c.is_alphabetic() && cs.next().is_none())
    };
    let letter_abbreviation = single(word).is_some_and(|c| {
        c.is_uppercase()
            || LETTER_ABBREVIATIONS.contains(&c)
            || tokens
                .next()
                .and_then(|p| p.strip_suffix('.'))
                .is_some_and(|p| single(p).is_some())
    });
    ends_with_mark(prev)
        && !letter_abbreviation
        && !LOWERCASE_ABBREVIATIONS
            .iter()
            .any(|a| a.eq_ignore_ascii_case(word))
}

/// [`ends_before_lowercase`] with the word that follows: `i.` before another
/// single letter with a dot is a spaced abbreviation ("i. d. r.",
/// "i. h. v."), before any other word the English "i" ("so do i. put ...").
fn cut_before_lowercase(prev: &str, next: &str) -> bool {
    let mut word = next.split(' ').next().unwrap_or("").chars();
    let dotted_letter = word.next().is_some_and(char::is_alphabetic) && word.next() == Some('.');
    let i = prev.rsplit(' ').next().is_some_and(|w| {
        w.trim_start_matches(|c: char| !c.is_alphanumeric())
            .eq_ignore_ascii_case("i.")
    });
    ends_before_lowercase(prev) && !(i && dotted_letter && word.all(|c| !c.is_alphanumeric()))
}

/// Units and currencies: after a number, a dot behind them ends a sentence
/// before a question ([`question_after_amount`]).
const UNITS: [&str; 29] = [
    "eur", "usd", "chf", "gbp", "sek", "sec", "secs", "min", "mins", "std", "hrs", "wk", "wks",
    "kg", "km", "cm", "mm", "ml", "qm", "stk", "pcs", "pct", "mio", "mrd", "tsd", "\u{20ac}", "$",
    "\u{a3}", "%",
];

/// Where [`boundary`] sees no end: `prev` ends with a dot after an amount and
/// a question opens behind it ("the rent is 950. can you add it?"). An
/// amount is a number with a unit or currency, or a number that can be no
/// ordinal or day: it holds `:` or `,`, or what stands after its last dot is
/// over 31. "am 5. was ist da?" and "am 3.10. was ist da?" stay whole. A pure
/// decision on the text.
fn question_after_amount(prev: &str, next: &str) -> bool {
    let Some(body) = prev.trim_end_matches(CLOSERS).strip_suffix('.') else {
        return false;
    };
    let mut tokens = body.rsplit(' ');
    let word = tokens.next().unwrap_or("").to_lowercase();
    let digit = |w: &str| w.contains(|c: char| c.is_ascii_digit());
    let unit = UNITS.contains(&word.as_str()) && tokens.next().is_some_and(digit);
    let number = word.trim_start_matches(|c: char| !c.is_alphanumeric());
    let amount = number.ends_with(|c: char| c.is_ascii_digit())
        && number
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ':'))
        && (number.contains([',', ':'])
            || number
                .rsplit('.')
                .next()
                .is_some_and(|n| n.parse::<u64>().map_or(n.len() > 2, |n| n > 31)));
    (unit || amount) && crate::closing::opens_a_question(next)
}

/// Whether a space between `prev` and `next` that stood for `newlines` line
/// breaks ends a sentence. The rule: a blank line always does; a line
/// break before a list marker does; otherwise only an end mark (see
/// [`ends_with_mark`]) followed by a token with a letter or digit: before a
/// word whose first letter is not lowercase always, before a lowercase one
/// unless the dot follows a single letter that abbreviates or a word of
/// [`LOWERCASE_ABBREVIATIONS`] ([`ends_before_lowercase`]; `i.` only before
/// another dotted letter, "i. d. r."). So a person who
/// writes without capitals is cut into sentences too, and every cut of the
/// earlier rule (capitals only) stays. A pure decision on the text.
pub fn boundary(prev: &str, next: &str, newlines: usize) -> bool {
    if newlines >= 2 || (newlines == 1 && list_marker(next) > 0) {
        return true;
    }
    let token = next.split(' ').next().unwrap_or("");
    !symbol_only(token)
        && ends_with_mark(prev)
        && (may_start(next) || cut_before_lowercase(prev, next))
}

/// The sentences of a text, whitespace collapsed, by the rule of
/// [`boundary`], and before a question after an amount
/// ([`question_after_amount`]). A pure function.
pub fn sentences(text: &str) -> Vec<String> {
    let b = Sentences::of(text, true, true, None);
    (0..b.pieces.len()).map(|k| b.piece(k)).collect()
}

impl Sentences {
    /// `raw` is one own segment; `msg_start` and `msg_end` say whether it
    /// begins or ends the message, `prev` is the own segment before it
    /// (across a block): when that ended a sentence, one starts here.
    fn of(raw: &str, msg_start: bool, msg_end: bool, prev: Option<&Sentences>) -> Sentences {
        let mut text = String::new();
        // How many line breaks each space stood for.
        let mut breaks: BTreeMap<usize, usize> = BTreeMap::new();
        let mut run = false;
        let mut run_newlines = 0usize;
        let mut lead_newlines = 0usize;
        for c in raw.chars() {
            if c.is_whitespace() {
                run = true;
                run_newlines += usize::from(c == '\n');
                continue;
            }
            if run {
                if text.is_empty() {
                    lead_newlines = run_newlines;
                } else {
                    breaks.insert(text.len(), run_newlines);
                    text.push(' ');
                }
            }
            run = false;
            run_newlines = 0;
            text.push(c);
        }
        let trail_newlines = if run { run_newlines } else { 0 };
        let mut cuts: Vec<usize> = Vec::new();
        let mut piece_start = 0usize;
        for (&i, &n) in &breaks {
            // The space of a list marker is part of the marker.
            if i < piece_start + list_marker(&text[piece_start..]) {
                continue;
            }
            let (prev, next) = (&text[..i], &text[i + 1..]);
            if boundary(prev, next, n) || question_after_amount(prev, next) {
                cuts.push(i);
                piece_start = i + 1;
            }
        }
        let mut pieces = Vec::new();
        let mut starts = std::collections::BTreeSet::new();
        let mut a = 0usize;
        for &c in cuts.iter().chain(std::iter::once(&text.len())) {
            if c > a {
                pieces.push((a, c));
                starts.insert(a);
                let m = list_marker(&text[a..c]);
                if m > 0 {
                    starts.insert(a + m);
                }
            }
            a = c + 1;
        }
        let start_ok = msg_start
            || lead_newlines >= 2
            || (lead_newlines == 1 && list_marker(&text) > 0)
            || prev.is_none_or(|p| {
                p.end_ok && (may_start(&text) || cut_before_lowercase(&p.text, &text))
            });
        let end_ok = msg_end || trail_newlines >= 2 || ends_with_mark(&text);
        Sentences {
            text,
            pieces,
            starts,
            start_ok,
            end_ok,
        }
    }

    /// The text of piece `k`.
    fn piece(&self, k: usize) -> String {
        self.pieces
            .get(k)
            .map(|&(a, b)| self.text[a..b].to_string())
            .unwrap_or_default()
    }

    /// The first and last piece when bytes `s..e` are whole sentences.
    fn whole_sentences(&self, s: usize, e: usize) -> Option<(usize, usize)> {
        let first = self.pieces.iter().position(|&(a, b)| a <= s && s < b)?;
        let last = self.pieces.iter().position(|&(a, b)| a < e && e <= b)?;
        let starts_ok = self.starts.contains(&s) && (first > 0 || self.start_ok);
        let ends_ok = self.pieces[last].1 == e && (last + 1 < self.pieces.len() || self.end_ok);
        (starts_ok && ends_ok).then_some((first, last))
    }

    /// The sentences around bytes `s..e`.
    fn enclosing(&self, s: usize, e: usize) -> String {
        let a = self
            .pieces
            .iter()
            .find(|&&(a, b)| a <= s && s < b)
            .map_or(0, |p| p.0);
        let b = self
            .pieces
            .iter()
            .find(|&&(a, b)| a < e && e <= b)
            .map_or(self.text.len(), |p| p.1);
        self.text[a..b].to_string()
    }
}

/// Runs of whitespace as one space, trimmed.
pub fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What the reader saw.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadStats {
    /// Lines read (empty lines included).
    pub lines: u64,
    /// Lines that are not JSON objects.
    pub unparsable: u64,
    /// Lines longer than the bound, skipped without being held.
    pub too_long: u64,
    /// Bookkeeping lines and lines of a type the reader does not know.
    pub skipped: u64,
    pub user_lines: u64,
    pub assistant_lines: u64,
    /// `user` lines with `origin.kind` human but a `promptSource` that is
    /// neither typed nor queued (or none): not counted as typed.
    pub human_unknown_source: u64,
    /// Lines whose `sessionId` is not the session of the file: never typed
    /// messages of this session.
    pub foreign_session: u64,
    /// In a transcript whose `user` lines carry `origin`: `user` lines
    /// without it. Their text is not quotable.
    pub without_origin: u64,
    /// The most bytes the line buffer held at once.
    pub buffer_peak: usize,
    /// Lines of a kind the reader does not know, in a format whose kinds it
    /// knows by name (Codex): counted in `skipped` too.
    #[serde(skip_serializing_if = "none")]
    pub unknown_kind: u64,
    /// Codex: user messages of turns the person did not start, as far as
    /// the reader knows, by what started them (the client's name for it).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub not_typed: BTreeMap<String, u64>,
    /// Messages the person took back, kept without words.
    #[serde(skip_serializing_if = "none")]
    pub taken_back: u64,
    /// Claude Code: messages on a branch the chat did not go on from, with
    /// no proof that the person took them back: kept with their words.
    #[serde(skip_serializing_if = "none")]
    pub branched: u64,
    /// Codex: messages of which only what the client puts before the words
    /// was found.
    #[serde(skip_serializing_if = "none")]
    pub without_words: u64,
    /// Bytes read.
    pub bytes: u64,
    /// The file ended in a line the client is still writing; it was left
    /// out.
    pub unfinished_tail: bool,
}

fn none(n: &u64) -> bool {
    *n == 0
}

impl ReadStats {
    /// The counts of `self` on top of `base` for the lines after `before`
    /// (counts as they stood then in the same read): what an archive that
    /// saw up to there adds. The peak and the tail are this read's.
    pub fn added_since(&self, base: &ReadStats, before: &ReadStats) -> ReadStats {
        let f = |b: u64, now: u64, then: u64| b + now.saturating_sub(then);
        ReadStats {
            lines: f(base.lines, self.lines, before.lines),
            unparsable: f(base.unparsable, self.unparsable, before.unparsable),
            too_long: f(base.too_long, self.too_long, before.too_long),
            skipped: f(base.skipped, self.skipped, before.skipped),
            user_lines: f(base.user_lines, self.user_lines, before.user_lines),
            assistant_lines: f(
                base.assistant_lines,
                self.assistant_lines,
                before.assistant_lines,
            ),
            human_unknown_source: f(
                base.human_unknown_source,
                self.human_unknown_source,
                before.human_unknown_source,
            ),
            foreign_session: f(
                base.foreign_session,
                self.foreign_session,
                before.foreign_session,
            ),
            without_origin: f(
                base.without_origin,
                self.without_origin,
                before.without_origin,
            ),
            unknown_kind: f(base.unknown_kind, self.unknown_kind, before.unknown_kind),
            not_typed: {
                let mut all = base.not_typed.clone();
                for (k, n) in &self.not_typed {
                    let then = before.not_typed.get(k).copied().unwrap_or(0);
                    *all.entry(k.clone()).or_default() += n.saturating_sub(then);
                }
                all
            },
            taken_back: f(base.taken_back, self.taken_back, before.taken_back),
            without_words: f(base.without_words, self.without_words, before.without_words),
            branched: f(base.branched, self.branched, before.branched),
            buffer_peak: self.buffer_peak.max(base.buffer_peak),
            bytes: f(base.bytes, self.bytes, before.bytes),
            unfinished_tail: self.unfinished_tail,
        }
    }
}

/// The assistant's text kept with one typed message, with its times.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssistantText {
    /// The texts `asked` is the end of, in order, each with the time of its
    /// line (bounded like `asked`).
    pub asked: Vec<(Option<String>, String)>,
    /// False for the message a resumed read starts at: the texts before it
    /// were not read, `asked` is the archive's.
    pub asked_read: bool,
    /// The time of the line `reply` comes from.
    pub reply: Option<String>,
    /// True when a boundary left some of it out.
    pub cut: bool,
}

impl AssistantText {
    /// Add a text to `asked`, keeping no more than its end needs.
    fn push(&mut self, time: Option<String>, text: &str) {
        let mut t = text.to_string();
        keep_tail(&mut t, MAX_ASKED_CHARS + 1);
        self.asked.push((time, t));
        while self.asked.len() > 1 && joined(&self.asked[1..]).chars().count() > MAX_ASKED_CHARS {
            self.asked.remove(0);
        }
    }

    /// What a message answers: the end of the texts, joined.
    pub(crate) fn asked_text(&self) -> Option<String> {
        let t = joined(&self.asked);
        (!t.is_empty()).then(|| tail_chars(&t, MAX_ASKED_CHARS))
    }
}

/// The texts, one per line.
fn joined(parts: &[(Option<String>, String)]) -> String {
    let l: Vec<&str> = parts.iter().map(|(_, t)| t.as_str()).collect();
    l.join("\n")
}

/// A transcript as read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transcript {
    pub format: TranscriptFormat,
    pub messages: Vec<TypedMessage>,
    /// How many bytes were read: up to the end of the last whole line (an
    /// unfinished last line that does not parse is left out: the client is
    /// writing it).
    pub read_bytes: u64,
    /// SHA-256 of those bytes, the first [`STAMP_HASH_HEX`] hex digits.
    pub read_hash: String,
    /// The same of the first bytes at each length asked for that the file
    /// reaches, wherever it falls.
    #[serde(skip)]
    pub prefix_hashes: Vec<(u64, String)>,
    /// A resumed read: the counts as they stood before the first line at or
    /// after [`Resume::counts_from`].
    #[serde(skip)]
    pub stats_before: Option<ReadStats>,
    /// Where the assistant's text kept with a message came from, by the
    /// message's position: what a chat's boundary is applied to. A message
    /// read from the archive has none.
    #[serde(skip)]
    pub sources: BTreeMap<usize, AssistantText>,
    /// A resumed read: the position and time of the archived messages
    /// before the one it starts at.
    #[serde(skip)]
    pub prior: Vec<(usize, Option<String>)>,
    /// The person took turns back. Which ones only a read from the start of
    /// the file tells ([`read_tail`]).
    #[serde(skip)]
    pub(crate) set_back: bool,
    /// The chat was copied from another and goes on by itself; not known of
    /// one read from the archive.
    #[serde(skip)]
    pub(crate) forked: bool,
    /// What was touched before the first typed message read: in a read that
    /// starts in the middle ([`read_tail`]) the turn of a message before it.
    #[serde(skip)]
    pub(crate) before_first: Touched,
    /// Subagent transcripts not read to their end (the bound on what one
    /// read takes): files they wrote may be missing.
    #[serde(skip)]
    pub(crate) agents_unread: usize,
    /// The subagents' transcripts were looked at.
    #[serde(skip)]
    pub(crate) agents_read: bool,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub version: Option<String>,
    /// The earliest and latest time of a user or assistant line, what the
    /// assistant did without a word included; read back from the archive, of
    /// a typed message.
    pub first_time: Option<String>,
    pub last_time: Option<String>,
    pub stats: ReadStats,
}

impl Transcript {
    /// Nothing read.
    pub(crate) fn empty(format: TranscriptFormat) -> Transcript {
        Transcript {
            format,
            messages: Vec::new(),
            read_bytes: 0,
            read_hash: String::new(),
            prefix_hashes: Vec::new(),
            stats_before: None,
            sources: BTreeMap::new(),
            prior: Vec::new(),
            set_back: false,
            forked: false,
            before_first: Touched::default(),
            agents_unread: 0,
            agents_read: false,
            session_id: None,
            cwd: None,
            version: None,
            first_time: None,
            last_time: None,
            stats: ReadStats::default(),
        }
    }

    /// The typed message at `position`.
    pub fn message(&self, position: usize) -> Option<&TypedMessage> {
        position
            .checked_sub(1)
            .and_then(|i| self.messages.get(i))
            .filter(|m| m.position == position)
            // Read back from the archive, a skipped line leaves a gap.
            .or_else(|| {
                (position > 0)
                    .then(|| self.messages.iter().find(|m| m.position == position))
                    .flatten()
            })
    }

    /// The stamp a note is bound to: the bytes read and their hash.
    pub fn stamp(&self) -> String {
        format!("{}:{}", self.read_bytes, self.read_hash)
    }

    /// The hash of the first `n` bytes, when `n` was asked for and the file
    /// reaches it.
    pub fn hash_at(&self, n: u64) -> Option<&str> {
        self.prefix_hashes
            .iter()
            .find(|(m, _)| *m == n)
            .map(|(_, h)| h.as_str())
    }
}

/// How many hex digits of SHA-256 a stamp carries.
pub const STAMP_HASH_HEX: usize = 20;

/// A stamp taken apart: the bytes read and the hash of them. `None` when it
/// is not of the form `<bytes>:<hex>`. A pure decision on the string.
pub fn parse_stamp(stamp: &str) -> Option<(u64, String)> {
    let (n, h) = stamp.trim().split_once(':')?;
    let n: u64 = n.parse().ok()?;
    (h.len() == STAMP_HASH_HEX && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| (n, h.to_ascii_lowercase()))
}

fn hex_of(h: &sha2::Sha256) -> String {
    use sha2::Digest as _;
    let d = h.clone().finalize();
    let mut s = String::new();
    for b in d.iter() {
        let _ = write!(s, "{b:02x}");
    }
    s.truncate(STAMP_HASH_HEX);
    s
}

/// A reader that hashes and counts what is consumed, while it is read: no
/// second pass over the file.
struct Hashing<R> {
    inner: R,
    hasher: sha2::Sha256,
    count: u64,
    last: Option<u8>,
    /// Lengths to take the hash of the bytes before, wherever they fall,
    /// ascending; the next one not reached yet; the hashes taken.
    marks: Vec<u64>,
    next_mark: usize,
    hashes: Vec<(u64, String)>,
}

impl<R: BufRead> Hashing<R> {
    fn new(inner: R, marks: &[u64]) -> Self {
        use sha2::Digest as _;
        let hasher = sha2::Sha256::new();
        let mut marks = marks.to_vec();
        marks.sort_unstable();
        marks.dedup();
        let mut hashes = Vec::new();
        let mut next_mark = 0;
        if marks.first() == Some(&0) {
            hashes.push((0, hex_of(&hasher)));
            next_mark = 1;
        }
        Hashing {
            inner,
            hasher,
            count: 0,
            last: None,
            marks,
            next_mark,
            hashes,
        }
    }
}

impl<R: BufRead> std::io::Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = {
            let avail = self.fill_buf()?;
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n
        };
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Hashing<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        use sha2::Digest as _;
        if amt > 0
            && let Ok(b) = self.inner.fill_buf()
        {
            let mut s = &b[..amt.min(b.len())];
            self.last = s.last().copied();
            // Split at each mark, so that its hash is taken wherever it
            // falls in a chunk.
            while let Some(&m) = self.marks.get(self.next_mark) {
                let Some(k) = m
                    .checked_sub(self.count)
                    .and_then(|k| usize::try_from(k).ok())
                    .filter(|k| *k <= s.len())
                else {
                    break;
                };
                let (a, rest) = s.split_at(k);
                self.hasher.update(a);
                self.count += a.len() as u64;
                self.hashes.push((m, hex_of(&self.hasher)));
                self.next_mark += 1;
                s = rest;
            }
            self.hasher.update(s);
            self.count += s.len() as u64;
        }
        self.inner.consume(amt);
    }
}

/// Why a file is not a transcript, or could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum TranscriptError {
    #[error("{0}")]
    Unreadable(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

// ------------------------------------------------------------- line reading

/// What one bounded read gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineRead {
    Eof,
    Line,
    /// The line was longer than the bound; its bytes were skipped.
    TooLong,
}

/// Read one line into `buf` (cleared first, without the newline), holding
/// at most `max` bytes: a longer line is read on to its end without being
/// kept. Line-based: the buffer never holds more than one line.
pub(crate) fn read_line_bounded<R: BufRead>(
    r: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<LineRead> {
    buf.clear();
    let mut too_long = false;
    let mut any = false;
    loop {
        let chunk = r.fill_buf()?;
        if chunk.is_empty() {
            return Ok(if !any {
                LineRead::Eof
            } else if too_long {
                LineRead::TooLong
            } else {
                LineRead::Line
            });
        }
        any = true;
        let (take, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i, true),
            None => (chunk.len(), false),
        };
        if !too_long {
            if buf.len() + take > max {
                too_long = true;
                buf.clear();
                buf.shrink_to(0);
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        // The line break apart: where a line ends is known with and
        // without it.
        r.consume(take);
        if done {
            r.consume(1);
        }
        if done {
            return Ok(if too_long {
                LineRead::TooLong
            } else {
                LineRead::Line
            });
        }
    }
}

/// True when `hay` holds `needle`.
fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// A cheap look at a line: can it be a `user` or `assistant` line, or an
/// attachment of a message typed while the assistant was working? Lines
/// without any of the markers are bookkeeping and never parsed.
fn may_matter(line: &[u8]) -> bool {
    [
        &b"\"type\":\"user\""[..],
        b"\"type\": \"user\"",
        b"\"type\":\"assistant\"",
        b"\"type\": \"assistant\"",
        b"\"type\":\"queued_command\"",
        b"\"type\": \"queued_command\"",
    ]
    .iter()
    .any(|n| contains(line, n))
}

// ------------------------------------------------------------- the lines

#[derive(Debug, Deserialize)]
struct Head {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Origin {
    kind: Option<String>,
    #[serde(rename = "promptSource")]
    prompt_source: Option<String>,
}

/// A field that is text for the tools read here and may be anything for
/// another tool.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Lenient {
    Text(String),
    Other(serde::de::IgnoredAny),
}

#[derive(Debug, Deserialize)]
struct RawInput {
    file_path: Option<String>,
    notebook_path: Option<String>,
    command: Option<Lenient>,
    title: Option<Lenient>,
}

/// The text of a tool's result: read only for a call that may have
/// published a page, and never kept.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ToolText {
    Text(String),
    Parts(Vec<ToolPart>),
    Other(serde::de::IgnoredAny),
}

#[derive(Debug, Deserialize)]
struct ToolPart {
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawBlock {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    name: Option<String>,
    input: Option<RawInput>,
    id: Option<String>,
    tool_use_id: Option<String>,
    is_error: Option<bool>,
    content: Option<ToolText>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawContent {
    Text(String),
    Blocks(Vec<RawBlock>),
    Other(serde::de::IgnoredAny),
}

#[derive(Debug, Deserialize)]
struct RawMessage {
    content: Option<RawContent>,
}

#[derive(Debug, Deserialize)]
struct RawLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    version: Option<String>,
    #[serde(rename = "isSidechain")]
    is_sidechain: Option<bool>,
    #[serde(rename = "isMeta")]
    is_meta: Option<bool>,
    #[serde(rename = "isCompactSummary")]
    is_compact_summary: Option<bool>,
    origin: Option<serde_json::Value>,
    #[serde(rename = "promptSource")]
    prompt_source: Option<String>,
    message: Option<RawMessage>,
    /// An `attachment` line's payload; read only when it is a
    /// `queued_command`.
    attachment: Option<serde_json::Value>,
    uuid: Option<String>,
    #[serde(rename = "parentUuid")]
    parent: Option<String>,
    #[serde(rename = "logicalParentUuid")]
    logical_parent: Option<String>,
    /// On the lines a forked chat took over from the one before.
    #[serde(rename = "forkedFrom")]
    forked_from: Option<serde::de::IgnoredAny>,
}

/// A `last-prompt` line: `explicit` when the person set the chat back.
#[derive(Debug, Deserialize)]
struct LastPrompt {
    #[serde(rename = "type")]
    kind: Option<String>,
    explicit: Option<bool>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
}

/// What a line is for the shape of a branch. A pure decision.
fn role_of(raw: &RawLine) -> tree::Role {
    use tree::Role;
    let result = |c: &RawContent| matches!(c, RawContent::Blocks(b) if b.iter().any(|b| b.kind.as_deref() == Some("tool_result")));
    let content = raw.message.as_ref().and_then(|m| m.content.as_ref());
    match raw.kind.as_deref() {
        Some("assistant") => Role::Work,
        Some("user")
            if raw.is_sidechain == Some(true)
                || raw.is_compact_summary == Some(true)
                || content.is_some_and(result) =>
        {
            Role::Work
        }
        Some("user") if raw.is_meta != Some(true) => Role::Prompt,
        Some("attachment") => match &raw.attachment {
            Some(a) if queued_prompt(a, &mut Vec::new()).is_some() => Role::Work,
            _ => Role::Other,
        },
        _ => Role::Other,
    }
}

/// A `user` line that may be a typed message under one of the two rules.
#[derive(Debug, Clone)]
struct Candidate {
    /// Typed under the origin rule.
    by_origin: bool,
    /// Typed under the older format's rule.
    by_shape: bool,
    time: Option<String>,
    segments: Vec<Segment>,
    pastes: Vec<Paste>,
    cut: bool,
    /// The assistant's text since the candidate before (bounded), with the
    /// time of each part.
    asked: AssistantText,
    reply: Option<String>,
    reply_time: Option<String>,
    reply_chars: usize,
    touched: Touched,
    /// A `queued_command` attachment: typed while the assistant worked.
    queued: bool,
    /// The person took its turn back.
    taken_back: bool,
    /// The byte offset where its line starts.
    start: u64,
    /// The byte offset just after its line.
    end: u64,
}

/// A message's own words kept up to the bound (an own segment is cut, never
/// a block marker), separators at the edges dropped and neighbouring own
/// parts joined; and whether anything was cut.
fn trimmed(texts: Vec<Segment>) -> (Vec<Segment>, bool) {
    let mut kept = 0usize;
    let mut cut = false;
    let mut segments = Vec::new();
    for s in texts {
        match s {
            Segment::Own(t) => {
                if kept >= MAX_MESSAGE_CHARS {
                    cut = true;
                    continue;
                }
                let (t, n) = cut_chars(&t, MAX_MESSAGE_CHARS - kept);
                if n > MAX_MESSAGE_CHARS - kept {
                    cut = true;
                }
                kept += t.chars().count();
                segments.push(Segment::Own(t));
            }
            other => segments.push(other),
        }
    }
    while matches!(segments.first(), Some(Segment::Own(t)) if t.trim().is_empty()) {
        segments.remove(0);
    }
    while matches!(segments.last(), Some(Segment::Own(t)) if t.trim().is_empty()) {
        segments.pop();
    }
    let mut merged: Vec<Segment> = Vec::new();
    for s in segments {
        match (merged.last_mut(), s) {
            (Some(Segment::Own(a)), Segment::Own(b)) => a.push_str(&b),
            (_, s) => merged.push(s),
        }
    }
    (merged, cut)
}

/// What a `queued_command` attachment is (a pure decision on its JSON):
/// `None` when it is not one of the person's typed messages (a task
/// notification or any other machine message: `commandMode` is not
/// `prompt` or `origin.kind` is not `human`); otherwise its text, or `Err`
/// when `prompt` has a shape the reader does not know. What was pasted into
/// it is added to `pastes`.
fn queued_prompt(
    att: &serde_json::Value,
    pastes: &mut Vec<Paste>,
) -> Option<Result<Vec<Segment>, ()>> {
    let human = att.get("commandMode").and_then(serde_json::Value::as_str) == Some("prompt")
        && att
            .get("origin")
            .and_then(|o| o.get("kind"))
            .and_then(serde_json::Value::as_str)
            == Some("human");
    if !human {
        return None;
    }
    let content = att
        .get("prompt")
        .and_then(|p| serde_json::from_value::<RawContent>(p.clone()).ok());
    Some(match content {
        Some(RawContent::Text(t)) => Ok(split_blocks(&t, pastes)),
        // Text and image blocks, as a `user` line carries them; any other
        // block (a tool result) is not read as typed words.
        Some(RawContent::Blocks(blocks))
            if blocks
                .iter()
                .all(|b| matches!(b.kind.as_deref(), Some("text" | "image"))) =>
        {
            let mut out: Vec<Segment> = Vec::new();
            for b in blocks {
                if b.kind.as_deref() == Some("image") {
                    out.push(Segment::Image);
                } else {
                    if !out.is_empty() {
                        out.push(Segment::Own("\n\n".into()));
                    }
                    out.extend(split_blocks(b.text.as_deref().unwrap_or_default(), pastes));
                }
            }
            Ok(out)
        }
        _ => Err(()),
    })
}

/// True when the text begins with an injected tag such as
/// `<command-name>` or `<local-command-stdout>`.
pub(crate) fn starts_with_tag(text: &str) -> bool {
    let t = text.trim_start();
    let Some(rest) = t.strip_prefix('<') else {
        return false;
    };
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && rest[name.len()..].starts_with(['>', ' ', '/'])
}

/// Tags that open a block that is not the person's own words wherever they
/// stand, not only at the start of a line.
const ANYWHERE: [&str; 2] = ["pasted_content", "system-reminder"];

/// The tag name at `s[i..]` when it is an opening tag `<name` followed by
/// `>`, `/` or whitespace; a name starts with a letter and holds letters,
/// digits, `-`, `_`, `.` and, not at its end (`<C:/x y.pdf>`), `:`.
fn open_tag_at(s: &str, i: usize) -> Option<&str> {
    let rest = s.get(i..)?.strip_prefix('<')?;
    let len = rest
        .char_indices()
        .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        .map(|(j, c)| j + c.len_utf8())
        .last()?;
    let name = &rest[..len];
    let after = &rest[len..];
    (name.starts_with(|c: char| c.is_ascii_alphabetic())
        && !name.ends_with(':')
        && (after.starts_with(['>', '/']) || after.starts_with(char::is_whitespace)))
    .then_some(name)
}

/// True when `s[..i]` ends at the start of a line: nothing but spaces and
/// tabs since the last line break or the start of the text.
fn at_line_start(s: &str, i: usize) -> bool {
    let before = s[..i].trim_end_matches([' ', '\t']);
    before.is_empty() || before.ends_with('\n')
}

/// The next block from `from` on: its start and its tag name. A tagged
/// block counts at the start of a line (block level); the tags of
/// [`ANYWHERE`] count everywhere.
fn next_block(s: &str, from: usize) -> Option<(usize, &str)> {
    let mut at = from;
    while let Some(k) = s.get(at..)?.find('<') {
        let i = at + k;
        if let Some(name) = open_tag_at(s, i)
            && (ANYWHERE.contains(&name) || at_line_start(s, i))
        {
            return Some((i, name));
        }
        at = i + 1;
    }
    None
}

/// The id of a paste among the attributes of its opening tag, as it stands
/// there: the client repeats it, `<pasted_content id="ab12">`, in the closing
/// tag, so that any other closing tag belongs to the pasted text.
fn paste_id<'a>(name: &str, attributes: &'a str) -> Option<&'a str> {
    attributes
        .split_whitespace()
        .find(|a| name == "pasted_content" && a.starts_with("id="))
}

/// A block by its own tags alone, wherever its closing tag stands.
struct Block {
    /// Where its text begins and ends.
    text: (usize, usize),
    /// Where the closing tag ends, or the message when there is none.
    end: usize,
    /// A paste with an id.
    marked: bool,
}

/// The block that the tag `<name` at `start` opens: up to the last closing
/// tag of its name, for a paste with an id of its name and id.
fn block_at(s: &str, start: usize, name: &str) -> Block {
    let after_open = start + 1 + name.len();
    let Some(te) = s[after_open..].find('>').map(|i| after_open + i) else {
        return Block {
            text: (after_open, s.len()),
            end: s.len(),
            marked: false,
        };
    };
    let id = paste_id(name, &s[after_open..te]);
    let close = match id {
        Some(id) => format!("</{name} {id}>"),
        None => format!("</{name}>"),
    };
    let from = te + 1;
    let (to, end) = match s[from..].rfind(&close) {
        // Self-closing: `<name ... />`.
        _ if s[..te].ends_with('/') => (from, from),
        Some(i) => (from + i, from + i + close.len()),
        None => (s.len(), s.len()),
    };
    Block {
        text: (from, to),
        end,
        marked: id.is_some(),
    }
}

/// Where the block that opens at `start` ends when no pasted text may end
/// it: an end inside a paste with an id that opened in the block moves to
/// the end of that paste, until it lies in none. The blocks that begin
/// before the new end and were read one after the other until now stay
/// covered too, so this only ever takes words away from the person.
///
/// The text of a paste with an id cannot know its closing tag. In it, a paste
/// tag without a closing tag behind the end is a quoted or a cut one, and is
/// ignored. That gives up one case: a later paste that holds the id of this
/// one and that the client never closed. The ids are random, one for each
/// paste, and the client always closes.
fn end_outside_pastes(s: &str, start: usize, block: &Block) -> usize {
    let (mut end, mut read, mut at) = (block.end, block.end, start + 1);
    while end < s.len()
        && let Some((i, name)) = next_block(s, at)
        && i < end
    {
        at = i + 1;
        if i >= read {
            read = block_at(s, i, name).end;
            end = end.max(read);
            continue;
        }
        let tag = s[at + name.len()..].split(['<', '>']).next();
        let tag = tag.filter(|t| !t.ends_with('/'));
        let Some(id) = tag.and_then(|t| paste_id(name, t)) else {
            continue;
        };
        let close = format!("</{name} {id}>");
        let quoted = block.marked && i < block.end;
        match s[end..].rfind(&close) {
            Some(k) => end += k + close.len(),
            None if quoted || s[i..end].contains(&close) => {}
            None => return s.len(),
        }
    }
    end
}

/// Split a typed text into own words and blocks that are not the person's:
/// every XML-like tagged block, `<name ...>` to its closing tag, the last of
/// them in the text (a paste may hold its own closing tag), and never to one
/// inside a paste with an id ([`end_outside_pastes`]); a block without its
/// closing tag runs to the end of the text. When in doubt, the words are not
/// the person's own.
pub fn segments_of(text: &str) -> Vec<Segment> {
    split_blocks(text, &mut Vec::new())
}

/// [`segments_of`], and the content of each pasted block added to `pastes`.
fn split_blocks(text: &str, pastes: &mut Vec<Paste>) -> Vec<Segment> {
    fn own(out: &mut Vec<Segment>, t: &str) {
        if !t.trim().is_empty() {
            out.push(Segment::Own(t.to_string()));
        }
    }
    let mut out: Vec<Segment> = Vec::new();
    let mut pos = 0;
    loop {
        let Some((start, name)) = next_block(text, pos) else {
            own(&mut out, &text[pos..]);
            return out;
        };
        own(&mut out, &text[pos..start]);
        let block = block_at(text, start, name);
        let end = end_outside_pastes(text, start, &block);
        let (from, to) = block.text;
        let inner = &text[from..if end > block.end { end } else { to }];
        let inner_len = inner.chars().count();
        out.push(if name == "pasted_content" {
            pastes.push(Paste::of(inner));
            Segment::Pasted(inner_len)
        } else {
            Segment::Injected(inner_len)
        });
        pos = end;
        if pos >= text.len() {
            return out;
        }
    }
}

/// The last `max` characters of `s`, with `...` in front when cut.
fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_string()
    } else {
        format!("...{}", s.chars().skip(n - max).collect::<String>())
    }
}

/// Keep only the last `max` characters of `buf`.
fn keep_tail(buf: &mut String, max: usize) {
    let n = buf.chars().count();
    if n > max {
        *buf = buf.chars().skip(n - max).collect();
    }
}

/// Cut `s` to `max` characters; the original length.
fn cut_chars(s: &str, max: usize) -> (String, usize) {
    let n = s.chars().count();
    if n <= max {
        (s.to_string(), n)
    } else {
        (s.chars().take(max).collect(), n)
    }
}

/// A timestamp as UTC RFC 3339 with milliseconds; `None` when it does not parse.
pub(crate) fn utc(ts: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(ts.trim())
        .ok()
        .map(|t| {
            t.with_timezone(&chrono::Utc)
                .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                .to_string()
        })
}

/// The start of the reason of a chat whose user messages are all not taken.
pub(crate) const NONE_TYPED: &str = "none of its user messages can be taken as typed by the person";

#[derive(Debug, Default)]
struct Builder {
    /// Whose lines these are: which reader takes them.
    client: Option<Client>,
    codex: codex::State,
    /// Lines were taken over from another chat.
    forked: bool,
    candidates: Vec<Candidate>,
    /// The byte offset just after the line being read.
    at: u64,
    /// The byte offset where the line being read starts.
    line_start: u64,
    /// A read that starts again at an archived message.
    resume: Option<Resume>,
    any_origin: bool,
    any_user: bool,
    any_parsed: bool,
    session_id: Option<String>,
    cwd: Option<String>,
    version: Option<String>,
    first_time: Option<String>,
    last_time: Option<String>,
    stats: ReadStats,
    unknown_types: BTreeMap<String, u64>,
    /// The session the file belongs to: lines of another are not its own.
    expected: Option<String>,
    /// The assistant's text since the last user message that was kept
    /// as a candidate, as much as its last [`MAX_ASKED_CHARS`] + 1
    /// characters need.
    pending_text: AssistantText,
    /// What was touched before the first candidate.
    before_first: Touched,
    /// Calls that may publish a page and have no result yet, with the
    /// title they give it.
    publishing: std::collections::HashMap<String, Option<String>>,
    /// A read that starts in the middle: the format known from elsewhere
    /// and the typed messages before it.
    tail: Option<(TranscriptFormat, usize)>,
    /// Claude Code: how the lines hang together.
    tree: tree::Tree,
    /// What the assistant says in the line being read, as much as an answer
    /// to it needs.
    said_here: Vec<(Option<String>, String)>,
}

impl Builder {
    /// Where what is touched now belongs: the turn of the last candidate.
    fn turn(&mut self) -> &mut Touched {
        match self.candidates.last_mut() {
            Some(c) => &mut c.touched,
            None => &mut self.before_first,
        }
    }

    fn time(&mut self, ts: Option<&str>) -> Option<String> {
        let t = utc(ts?)?;
        if self.first_time.as_ref().is_none_or(|f| t < *f) {
            self.first_time = Some(t.clone());
        }
        if self.last_time.as_ref().is_none_or(|l| t > *l) {
            self.last_time = Some(t.clone());
        }
        Some(t)
    }

    fn line(&mut self, bytes: &[u8]) {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        if self.client == Some(Client::Codex) {
            return codex::line(self, bytes);
        }
        if !may_matter(bytes) {
            self.place(bytes);
            // Bookkeeping. The first few are parsed to learn their types
            // and that the file is JSON at all; the rest are only counted.
            if self.stats.skipped < 50 {
                match serde_json::from_slice::<Head>(bytes) {
                    Ok(h) => {
                        self.any_parsed = true;
                        *self
                            .unknown_types
                            .entry(h.kind.unwrap_or_else(|| "(none)".into()))
                            .or_default() += 1;
                    }
                    Err(_) => {
                        self.stats.unparsable += 1;
                        return;
                    }
                }
            }
            self.stats.skipped += 1;
            return;
        }
        let raw: RawLine = match serde_json::from_slice(bytes) {
            Ok(r) => r,
            Err(_) => {
                // A known type with fields of an unexpected shape: not a
                // line the reader can trust.
                self.place(bytes);
                self.stats.unparsable += 1;
                return;
            }
        };
        self.any_parsed = true;
        let foreign = matches!(
            (&self.expected, &raw.session_id),
            (Some(want), Some(got)) if want != got
        );
        // Every line names the folder the chat works in at that moment.
        let here = (!foreign).then(|| Touched {
            folders: raw
                .cwd
                .iter()
                .map(|c| europenny_facts::one_line(c))
                .collect(),
            until: raw.timestamp.as_deref().and_then(utc),
            ..Touched::default()
        });
        self.forked |= raw.forked_from.is_some();
        let mut raw = raw;
        let link = tree::Link {
            uuid: raw.uuid.take(),
            parent: raw.parent.take(),
            logical_parent: raw.logical_parent.take(),
        };
        let role = role_of(&raw);
        let candidates = self.candidates.len();
        match raw.kind.as_deref() {
            Some("user" | "assistant") if foreign => {
                // Another session's line in this file: counted, never read
                // as this session's words or replies.
                self.any_parsed = true;
                if raw.kind.as_deref() == Some("user") {
                    self.any_user = true;
                }
                self.stats.foreign_session += 1;
            }
            Some("attachment") if foreign => {
                // Another session's message typed while it worked: counted
                // as another session's line, never read.
                let att = raw.attachment.as_ref();
                let typed = att.and_then(|a| queued_prompt(a, &mut Vec::new()));
                if typed.is_some() {
                    self.stats.foreign_session += 1;
                } else {
                    self.stats.skipped += 1;
                }
            }
            Some("user") => self.user(raw),
            Some("assistant") => self.assistant(raw),
            Some("attachment") => self.attachment(raw),
            _ => self.stats.skipped += 1,
        }
        let typed = (self.candidates.len() > candidates).then_some(candidates);
        let said = std::mem::take(&mut self.said_here);
        self.tree.add(link, role, typed, said);
        if let Some(here) = here {
            self.turn().merge(here);
        }
    }

    /// The place of a line that is not read further: the next message may go
    /// on from it. And the client's line that the person set the chat back.
    fn place(&mut self, bytes: &[u8]) {
        if contains(bytes, b"\"parentUuid\"") {
            if let Ok(link) = serde_json::from_slice(bytes) {
                self.tree.add(link, tree::Role::Other, None, Vec::new());
            }
        } else if bytes.len() < 4096
            && contains(bytes, b"\"explicit\"")
            && let Ok(l) = serde_json::from_slice::<LastPrompt>(bytes)
            && l.kind.as_deref() == Some("last-prompt")
            && l.explicit == Some(true)
            && (self.expected.is_none() || l.session_id == self.expected)
        {
            self.tree.set_back();
        }
    }

    /// A `queued_command` attachment of the person (see [`queued_prompt`]):
    /// a typed message with the prompt as its words and the attachment's
    /// time. The copy in `rendered` and the echo in the next tool result are
    /// never read. Anything else of the type is bookkeeping; a prompt of a
    /// shape the reader does not know is counted as unparsable.
    fn attachment(&mut self, raw: RawLine) {
        let is_queued = raw
            .attachment
            .as_ref()
            .and_then(|a| a.get("type"))
            .and_then(serde_json::Value::as_str)
            == Some("queued_command");
        let Some(att) = raw.attachment.as_ref().filter(|_| is_queued) else {
            self.stats.skipped += 1;
            return;
        };
        let mut pastes = Vec::new();
        let texts = match queued_prompt(att, &mut pastes) {
            None => {
                self.stats.skipped += 1;
                return;
            }
            Some(Err(())) => {
                self.stats.unparsable += 1;
                return;
            }
            Some(Ok(t)) => t,
        };
        if raw.is_sidechain == Some(true) {
            self.stats.skipped += 1;
            return;
        }
        let own_time = att
            .get("timestamp")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let line_time = self.common(&raw);
        let time = self.time(own_time.as_deref()).or(line_time);
        self.candidate(texts, pastes, time, true, true, true);
    }

    fn common(&mut self, raw: &RawLine) -> Option<String> {
        if self.session_id.is_none() {
            self.session_id.clone_from(&raw.session_id);
        }
        if self.cwd.is_none() {
            self.cwd.clone_from(&raw.cwd);
        }
        if raw.version.is_some() {
            self.version.clone_from(&raw.version);
        }
        self.time(raw.timestamp.as_deref())
    }

    fn user(&mut self, raw: RawLine) {
        self.stats.user_lines += 1;
        self.any_user = true;
        let time = self.common(&raw);
        let origin: Option<Origin> = raw
            .origin
            .as_ref()
            .map(|v| serde_json::from_value(v.clone()).unwrap_or_default());
        if raw.origin.is_some() {
            self.any_origin = true;
        }
        let meta = raw.is_meta == Some(true);
        let summary = raw.is_compact_summary == Some(true);
        let side = raw.is_sidechain == Some(true);
        let mut texts: Vec<Segment> = Vec::new();
        let mut pastes = Vec::new();
        let mut tool_result = false;
        let mut raw_text = String::new();
        match raw.message.and_then(|m| m.content) {
            Some(RawContent::Text(t)) => {
                raw_text.push_str(&t);
                texts.extend(split_blocks(&t, &mut pastes));
            }
            Some(RawContent::Blocks(blocks)) => {
                for b in blocks {
                    match b.kind.as_deref() {
                        Some("text") => {
                            let t = b.text.unwrap_or_default();
                            if raw_text.is_empty() {
                                raw_text.push_str(&t);
                            }
                            if !texts.is_empty() {
                                texts.push(Segment::Own("\n\n".into()));
                            }
                            texts.extend(split_blocks(&t, &mut pastes));
                        }
                        Some("image") => texts.push(Segment::Image),
                        Some("tool_result") => {
                            tool_result = true;
                            self.result(b);
                        }
                        _ => {}
                    }
                }
            }
            Some(RawContent::Other(_)) | None => {}
        }
        let plain = !meta && !summary && !side && !tool_result;
        let source = origin
            .as_ref()
            .and_then(|o| o.prompt_source.clone())
            .or(raw.prompt_source.clone());
        let human = origin.as_ref().and_then(|o| o.kind.as_deref()) == Some("human");
        let known_source = matches!(source.as_deref(), Some("typed" | "queued"));
        if human && plain && !known_source {
            self.stats.human_unknown_source += 1;
        }
        let by_origin = plain && human && known_source;
        let by_shape = plain && raw.origin.is_none() && !starts_with_tag(&raw_text);
        if !by_origin && !by_shape {
            return;
        }
        self.candidate(texts, pastes, time, by_origin, by_shape, false);
    }

    /// The result of a call that may have published a page: the page.
    fn result(&mut self, b: RawBlock) {
        let Some(title) = b.tool_use_id.and_then(|id| self.publishing.remove(&id)) else {
            return;
        };
        let text = match b.content {
            Some(ToolText::Text(t)) => t,
            Some(ToolText::Parts(p)) => p
                .into_iter()
                .filter_map(|p| p.text)
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return,
        };
        if b.is_error != Some(true)
            && let Some(page) = page_of(&text, title)
        {
            self.turn().merge(Touched {
                pages: vec![page],
                ..Touched::default()
            });
        }
    }

    /// A line that may be a typed message: its own words kept up to the
    /// bound, with the assistant's text since the candidate before.
    fn candidate(
        &mut self,
        texts: Vec<Segment>,
        pastes: Vec<Paste>,
        time: Option<String>,
        by_origin: bool,
        by_shape: bool,
        queued: bool,
    ) {
        let (merged, cut) = trimmed(texts);
        let asked = std::mem::take(&mut self.pending_text);
        self.candidates.push(Candidate {
            by_origin,
            by_shape,
            time,
            segments: merged,
            pastes,
            cut,
            asked,
            reply: None,
            reply_time: None,
            reply_chars: 0,
            touched: Touched::default(),
            queued,
            taken_back: false,
            start: self.line_start,
            end: self.at,
        });
    }

    fn assistant(&mut self, raw: RawLine) {
        self.stats.assistant_lines += 1;
        let time = self.common(&raw);
        let side = raw.is_sidechain == Some(true);
        let cwd = raw.cwd;
        let Some(RawContent::Blocks(blocks)) = raw.message.and_then(|m| m.content) else {
            return;
        };
        for b in &blocks {
            let title = match b.input.as_ref().and_then(|i| i.title.as_ref()) {
                Some(Lenient::Text(t)) => Some(t.clone()),
                _ => None,
            };
            if let (Some("tool_use"), Some(id), Some(name)) = (b.kind.as_deref(), &b.id, &b.name)
                && publishes(name)
            {
                self.publishing.insert(id.clone(), title);
            }
        }
        // A subagent's lines give what it touched, never its text.
        self.turn().blocks(&blocks, cwd.as_deref());
        if side {
            return;
        }
        for b in blocks {
            if b.kind.as_deref() == Some("text") {
                let mut t = b.text.as_deref().unwrap_or_default().trim().to_string();
                keep_tail(&mut t, MAX_ASKED_CHARS + 1);
                if !t.is_empty() {
                    self.said_here.push((time.clone(), t));
                }
                self.said(time.as_ref(), b.text.as_deref().unwrap_or_default());
            }
        }
    }

    /// A text of the assistant: what the next message may answer, and so
    /// far the last one of its turn.
    fn said(&mut self, time: Option<&String>, text: &str) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        self.pending_text.push(time.cloned(), t);
        if let Some(c) = self.candidates.last_mut() {
            let (s, n) = cut_chars(t, MAX_REPLY_CHARS);
            c.reply = Some(s);
            c.reply_time = time.cloned();
            c.reply_chars = n;
        }
    }

    fn finish(mut self) -> Result<Transcript, TranscriptError> {
        if let Some(r) = &self.resume {
            // Resumed at an archived message: the format is the archive's.
            // An older-format stretch whose new lines carry the marker has
            // changed its format, and is read whole again.
            if r.format == TranscriptFormat::NoTypedMarker && self.any_origin {
                return Err(TranscriptError::Unreadable(
                    "the format changed since the archived part; read from the start".into(),
                ));
            }
            if self.candidates.first().is_none_or(|c| c.start != r.start) {
                return Err(TranscriptError::Unreadable(
                    "the archived message is not where it was; read from the start".into(),
                ));
            }
            // Of Claude Code, also when a line goes on from one of the part
            // not read, or the new part branches: that may be a rewind.
            let t = &self.tree;
            if self.codex.set_back || t.said || t.unknown_parent || t.forked {
                return Err(TranscriptError::Unreadable(
                    "turns were taken back since the archived part; read from the start".into(),
                ));
            }
        }
        if let Some(why) = self.codex.not_the_persons {
            return Err(TranscriptError::Unreadable(why));
        }
        if !self.any_parsed && self.tail.is_none() {
            return Err(TranscriptError::Unreadable(if self.stats.lines == 0 {
                "the file is empty".into()
            } else {
                format!(
                    "none of its {} lines is a JSON object of a known shape",
                    self.stats.lines
                )
            }));
        }
        let whole = self.resume.is_none() && self.tail.is_none();
        if self.client == Some(Client::Codex) && whole && self.session_id.is_none() {
            // Without it nothing says who started the thread.
            return Err(TranscriptError::Unreadable(
                "no `session_meta` line names this thread; the format may have changed".into(),
            ));
        }
        if !self.any_user && self.tail.is_none() {
            let types: Vec<String> = self
                .unknown_types
                .iter()
                .take(8)
                .map(|(k, n)| format!("{k} {n}"))
                .collect();
            let what = match self.client {
                Some(Client::Codex) => "message marked as typed",
                _ => "`user` line",
            };
            return Err(TranscriptError::Unreadable(format!(
                "no {what} in {} lines (types seen: {}); the format may have changed",
                self.stats.lines,
                if types.is_empty() {
                    "none".into()
                } else {
                    types.join(", ")
                }
            )));
        }
        if self.client == Some(Client::Codex)
            && whole
            && self.candidates.is_empty()
            && self.stats.user_lines > self.stats.foreign_session
        {
            let by: Vec<String> = self
                .stats
                .not_typed
                .keys()
                .map(|k| format!("`{k}`"))
                .collect();
            return Err(TranscriptError::Unreadable(if by.is_empty() {
                format!("{NONE_TYPED}: their shape is not known; the format may have changed")
            } else {
                format!(
                    "{NONE_TYPED}: Codex says they were started by {}, which this europenny does not know as the person",
                    by.join(", ")
                )
            }));
        }
        let format = match (&self.resume, &self.tail) {
            (Some(r), _) => r.format,
            (None, Some((f, _))) => *f,
            _ if self.any_origin => TranscriptFormat::Origin,
            _ => TranscriptFormat::NoTypedMarker,
        };
        let base = match (&self.resume, &self.tail) {
            (Some(r), _) => r.position_before,
            (None, Some((_, n))) => *n,
            _ => 0,
        };
        let mut first_asked = self.resume.as_ref().map(|r| r.asked.clone());
        // Keep the messages typed under the format's rule; what followed a
        // dropped candidate belongs to the turn before it.
        let mut messages: Vec<TypedMessage> = Vec::new();
        let mut before_first = self.before_first;
        let mut stats = self.stats;
        // What a kept message answers: all assistant text since the kept
        // message before it, a dropped user line in between notwithstanding.
        let mut since = AssistantText::default();
        let mut sources: BTreeMap<usize, AssistantText> = BTreeMap::new();
        let first_from = self.resume.as_ref().and_then(|r| r.asked_from.clone());
        // In a part of the file the branches are not known: only that the
        // chat was set back.
        let said = self.tree.said && self.tail.is_some();
        let (back, aside) = match whole {
            true => self.tree.finish(),
            false => Default::default(),
        };
        // What the first message taken back answered: what the next one that
        // counts answers.
        let mut answered: Option<AssistantText> = None;
        let counts = |c: &Candidate| match format {
            TranscriptFormat::Origin => c.by_origin,
            TranscriptFormat::NoTypedMarker => c.by_shape,
        };
        let typed: Vec<bool> = self.candidates.iter().map(counts).collect();
        let mut answers = match whole {
            true => self.tree.answers(&typed),
            false => Default::default(),
        };
        for (i, mut c) in self.candidates.into_iter().enumerate() {
            let typed = counts(&c);
            if format == TranscriptFormat::Origin && c.by_shape && !c.by_origin {
                stats.without_origin += 1;
            }
            for (time, text) in c.asked.asked {
                since.push(time, &text);
            }
            if back.contains(&i) {
                answered.get_or_insert_with(|| since.clone());
                stats.taken_back += u64::from(typed);
                c.taken_back = true;
                c.pastes.clear();
                without_words(&mut c.segments);
            } else {
                since = answered.take().unwrap_or(since);
                stats.branched += u64::from(typed && aside.contains(&i));
            }
            if let Some(a) = answers.remove(&i) {
                since = a;
            }
            if typed {
                let position = base + messages.len() + 1;
                let mut source = std::mem::take(&mut since);
                source.reply = c.reply_time;
                // The message a resumed read starts at keeps what it
                // answered as archived: the text before it was not read.
                let (asked, asked_from) = match first_asked.take() {
                    Some(a) => (a, first_from.clone()),
                    None => {
                        source.asked_read = true;
                        (source.asked_text(), None)
                    }
                };
                sources.insert(position, source);
                let mut m = TypedMessage {
                    position,
                    time: c.time,
                    segments: c.segments,
                    pastes: c.pastes,
                    cut: c.cut,
                    asked,
                    asked_from,
                    reply: c.reply,
                    reply_chars: c.reply_chars,
                    files: Vec::new(),
                    files_more: 0,
                    named: Vec::new(),
                    named_more: 0,
                    unresolved: 0,
                    read: Vec::new(),
                    read_more: 0,
                    handed: Vec::new(),
                    pages: Vec::new(),
                    folders: Vec::new(),
                    until: None,
                    queued: c.queued,
                    taken_back: c.taken_back,
                    start: c.start,
                    end: c.end,
                };
                m.touch(c.touched);
                if m.taken_back {
                    m.handed.clear();
                }
                messages.push(m);
            } else if let Some(prev) = messages.last_mut() {
                if c.reply.is_some() {
                    prev.reply = c.reply;
                    prev.reply_chars = c.reply_chars;
                    if let Some(s) = sources.get_mut(&prev.position) {
                        s.reply = c.reply_time;
                    }
                }
                prev.touch(c.touched);
            } else {
                before_first.merge(c.touched);
            }
        }
        Ok(Transcript {
            format,
            messages,
            session_id: self.session_id,
            cwd: self.cwd,
            version: self.version,
            first_time: self.first_time,
            last_time: self.last_time,
            stats,
            read_bytes: 0,
            read_hash: String::new(),
            prefix_hashes: Vec::new(),
            stats_before: None,
            sources,
            prior: self.resume.map(|r| r.prior).unwrap_or_default(),
            set_back: self.codex.set_back || said || !back.is_empty(),
            forked: self.forked || self.codex.forked,
            before_first,
            agents_unread: 0,
            agents_read: false,
        })
    }
}

/// Read a transcript from `reader`, at most `limit` bytes (the size the
/// caller's stamp names, so a file still being written is read as it was
/// stamped), lines of at most `max_line` bytes. With `session`, lines of
/// another session (by their `sessionId`) are counted and left out.
pub fn read_transcript<R: std::io::Read>(
    reader: R,
    limit: u64,
    max_line: usize,
    session: Option<&str>,
) -> Result<Transcript, TranscriptError> {
    read_transcript_at(reader, limit, max_line, session, &[])
}

/// [`read_transcript`], and the hash of the first bytes at each of the
/// lengths `marks` that the file reaches (what a note checks its stamp against). Bytes are
/// hashed as they are read. An unfinished last line (no line break at the
/// end) that does not parse is counted as a line but not read: the client
/// is still writing it, and it is not part of `read_bytes`.
pub fn read_transcript_at<R: std::io::Read>(
    reader: R,
    limit: u64,
    max_line: usize,
    session: Option<&str>,
    marks: &[u64],
) -> Result<Transcript, TranscriptError> {
    let c = Client::ClaudeCode;
    read_inner(c, reader, limit, max_line, session, marks, Begin::Start)
}

/// Where a read starts again: at the line of the last archived typed
/// message, with what the archive keeps of the part before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resume {
    /// The byte offset where the line of that message starts.
    pub start: u64,
    /// Its position less one: the typed messages before it.
    pub position_before: usize,
    /// The format of the archived part.
    pub format: TranscriptFormat,
    /// What the message answered, as archived.
    pub asked: Option<String>,
    /// The time of the earliest text in it, as archived.
    pub asked_from: Option<String>,
    /// The position and time of the archived messages before it.
    pub prior: Vec<(usize, Option<String>)>,
    /// Where the archived part ends: the reader's counts are also taken
    /// as they stand at the first line from there on
    /// ([`Transcript::stats_before`]), so that the archive adds only the
    /// counts of lines it has not seen.
    pub counts_from: u64,
    /// The folder that message was typed in, as archived: Codex names it
    /// on a line before the message.
    pub folder: Option<String>,
}

/// [`read_transcript_at`] from the line `resume` names on: the bytes before
/// it are hashed (for the stamp and the `marks`) but not parsed, positions
/// go on from the archive's, and the format is the archive's. Only the
/// archive reads this way; it checks the hash of the archived part, and an
/// error (the line is not a typed message there, the format changed) means:
/// read from the start.
pub fn read_transcript_resumed<R: std::io::Read>(
    reader: R,
    limit: u64,
    max_line: usize,
    session: Option<&str>,
    marks: &[u64],
    resume: &Resume,
) -> Result<Transcript, TranscriptError> {
    read_inner(
        Client::ClaudeCode,
        reader,
        limit,
        max_line,
        session,
        marks,
        Begin::Message(resume),
    )
}

/// Where a read begins.
enum Begin<'a> {
    Start,
    /// At an archived message; the bytes before it are hashed.
    Message(&'a Resume),
    /// The reader stands in the middle of the file: the offset, the format
    /// known and the typed messages before it.
    Middle(u64, TranscriptFormat, usize),
}

/// A reader that ends when the time is up: the line it was in is then an
/// unfinished one and left out.
pub(crate) struct Until<R> {
    pub inner: R,
    pub deadline: std::time::Instant,
}

impl<R: std::io::Read> std::io::Read for Until<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if std::time::Instant::now() >= self.deadline {
            return Ok(0);
        }
        self.inner.read(buf)
    }
}

/// Open a regular file at `start`; a link is refused.
pub(crate) fn open_at(path: &Path, start: u64) -> Result<std::fs::File, TranscriptError> {
    use std::io::Seek as _;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(TranscriptError::Unreadable(
            "it is a link or not a regular file; links are not followed".into(),
        ));
    }
    let mut f = std::fs::File::open(path)?;
    f.seek(std::io::SeekFrom::Start(start))?;
    Ok(f)
}

/// Read only bytes `start..size` of a transcript, until `deadline`: for a
/// view that needs what was touched lately, not for the archive or a note
/// (its hash covers only this part). `known` is the format and the number
/// of typed messages before `start`; a line cut at `start` is skipped. What
/// was touched before the first typed message is in `before_first`.
pub(crate) fn read_tail(
    path: &Path,
    start: u64,
    size: u64,
    session: &str,
    known: (TranscriptFormat, usize),
    deadline: std::time::Instant,
) -> Result<Transcript, TranscriptError> {
    let inner: Box<dyn std::io::Read> = if crate::packed::is_packed(path) {
        let mut inner = Until {
            inner: crate::packed::open(path)?,
            deadline,
        };
        std::io::copy(
            &mut std::io::Read::by_ref(&mut inner).take(start),
            &mut std::io::sink(),
        )?;
        Box::new(inner)
    } else {
        Box::new(open_at(path, start)?)
    };
    let from = if start == 0 {
        Begin::Start
    } else {
        Begin::Middle(start, known.0, known.1)
    };
    read_inner(
        Client::of(&path.to_string_lossy()),
        Until { inner, deadline },
        size.saturating_sub(start),
        MAX_LINE_BYTES,
        Some(session),
        &[],
        from,
    )
}

/// The time of a line of a subagent's transcript and what it touched;
/// `None` for a line that is not an assistant's.
pub(crate) fn agent_line(bytes: &[u8]) -> Option<Touched> {
    if !contains(bytes, b"\"assistant\"") {
        return None;
    }
    let raw: RawLine = serde_json::from_slice(bytes).ok()?;
    if raw.kind.as_deref() != Some("assistant") {
        return None;
    }
    let mut t = Touched {
        folders: raw
            .cwd
            .iter()
            .map(|c| europenny_facts::one_line(c))
            .collect(),
        until: raw.timestamp.as_deref().and_then(utc),
        ..Touched::default()
    };
    if let Some(RawContent::Blocks(b)) = raw.message.and_then(|m| m.content) {
        t.blocks(&b, raw.cwd.as_deref());
    }
    Some(t)
}

#[cfg(test)]
thread_local! {
    /// Passes over a transcript on this thread (tests count them: one sweep
    /// reads a grown transcript once).
    pub(crate) static PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[allow(clippy::too_many_arguments)]
fn read_inner<R: std::io::Read>(
    client: Client,
    reader: R,
    limit: u64,
    max_line: usize,
    session: Option<&str>,
    marks: &[u64],
    from: Begin<'_>,
) -> Result<Transcript, TranscriptError> {
    #[cfg(test)]
    PASSES.with(|c| c.set(c.get() + 1));
    let (resume, middle) = match from {
        Begin::Start => (None, None),
        Begin::Message(r) => (Some(r), None),
        Begin::Middle(at, f, n) => (None, Some((at, f, n))),
    };
    let mut r = Hashing::new(
        BufReader::with_capacity(64 * 1024, reader.take(limit)),
        marks,
    );
    let mut buf: Vec<u8> = Vec::new();
    let mut b = Builder {
        client: Some(client),
        expected: session.map(str::to_string),
        resume: resume.cloned(),
        tail: middle.map(|(_, f, n)| (f, n)),
        ..Builder::default()
    };
    b.codex.begin_in(resume.and_then(|r| r.folder.clone()));
    if let Some((at, _, _)) = middle {
        r.count = at;
    }
    if let Some(res) = resume {
        // Hash the archived part without parsing it.
        let mut left = res.start;
        while left > 0 {
            let n = {
                let chunk = r.fill_buf()?;
                if chunk.is_empty() {
                    break;
                }
                usize::try_from(left).map_or(chunk.len(), |l| l.min(chunk.len()))
            };
            r.consume(n);
            left -= n as u64;
        }
        if left > 0 {
            return Err(TranscriptError::Unreadable(
                "the transcript is shorter than its archived part".into(),
            ));
        }
    }
    let mut stats_before: Option<ReadStats> = None;
    loop {
        b.line_start = r.count;
        if let Some(res) = resume
            && stats_before.is_none()
            && r.count >= res.counts_from
        {
            stats_before = Some(b.stats.clone());
        }
        let saved = (r.hasher.clone(), r.count);
        let got = read_line_bounded(&mut r, &mut buf, max_line)?;
        b.stats.buffer_peak = b.stats.buffer_peak.max(buf.capacity());
        let whole = r.last == Some(b'\n');
        let unfinished =
            |buf: &[u8]| !whole && serde_json::from_slice::<serde::de::IgnoredAny>(buf).is_err();
        match got {
            LineRead::Eof => break,
            LineRead::TooLong if !whole => {
                (r.hasher, r.count) = saved;
                b.stats.lines += 1;
                b.stats.unfinished_tail = true;
                break;
            }
            LineRead::Line if unfinished(&buf) => {
                (r.hasher, r.count) = saved;
                b.stats.lines += 1;
                b.stats.unfinished_tail = true;
                break;
            }
            LineRead::TooLong => {
                b.stats.lines += 1;
                b.stats.too_long += 1;
            }
            LineRead::Line => {
                b.stats.lines += 1;
                b.stats.bytes += buf.len() as u64 + u64::from(whole);
                // A message ends where its line ends, the line break left
                // out: the same whether the break was written yet or not.
                b.at = r.count - u64::from(whole);
                b.line(&buf);
            }
        }
    }
    let (read_bytes, read_hash) = (r.count, hex_of(&r.hasher));
    let prefix_hashes = std::mem::take(&mut r.hashes);
    let mut t = b.finish()?;
    t.read_bytes = read_bytes;
    t.read_hash = read_hash;
    t.prefix_hashes = prefix_hashes;
    t.stats_before = resume.map(|_| stats_before.unwrap_or_else(|| t.stats.clone()));
    Ok(t)
}

/// Read the transcript at `path` up to `limit` bytes. A link is refused:
/// links are not followed.
pub fn read_transcript_file(
    path: &Path,
    limit: u64,
    session: Option<&str>,
) -> Result<Transcript, TranscriptError> {
    read_transcript_file_at(path, limit, session, &[])
}

/// [`read_transcript_file`] with the hashes of the first bytes at `marks`
/// (see [`read_transcript_at`]).
pub fn read_transcript_file_at(
    path: &Path,
    limit: u64,
    session: Option<&str>,
    marks: &[u64],
) -> Result<Transcript, TranscriptError> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(TranscriptError::Unreadable(
            "it is a link or not a regular file; links are not followed".into(),
        ));
    }
    read_inner(
        Client::of(&path.to_string_lossy()),
        crate::packed::open(path)?,
        limit,
        MAX_LINE_BYTES,
        session,
        marks,
        Begin::Start,
    )
}

/// [`read_transcript_resumed`] on the file at `path`; a link is refused.
pub fn read_transcript_file_resumed(
    path: &Path,
    limit: u64,
    session: Option<&str>,
    marks: &[u64],
    resume: &Resume,
) -> Result<Transcript, TranscriptError> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(TranscriptError::Unreadable(
            "it is a link or not a regular file; links are not followed".into(),
        ));
    }
    read_inner(
        Client::of(&path.to_string_lossy()),
        crate::packed::open(path)?,
        limit,
        MAX_LINE_BYTES,
        session,
        marks,
        Begin::Message(resume),
    )
}

/// What a short look at a transcript found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// A `user` line was found.
    Readable,
    /// The whole file was read and it is not a transcript: the reason.
    Unreadable(String),
    /// A whole thread the person did not type (Codex: started by a subagent
    /// or a script): the reason. It is never read.
    NotThePersons(String),
    /// The look ended at its bound before deciding.
    Undecided,
}

/// Look at the first `budget` bytes of a transcript for a `user` line, for
/// the sweep: cheap, it stops at the first one.
pub fn probe(path: &Path, budget: u64) -> Probe {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return Probe::Unreadable(format!("it cannot be opened: {e}")),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Probe::Unreadable(
            "it is a link or not a regular file; links are not followed".into(),
        );
    }
    let f = match crate::packed::open(path) {
        Ok(f) => f,
        Err(TranscriptError::Unreadable(why)) => return Probe::Unreadable(why),
        Err(TranscriptError::Io(e)) => {
            return Probe::Unreadable(format!("it cannot be opened: {e}"));
        }
    };
    let size = crate::packed::content_size(path, &meta);
    let mut r = BufReader::with_capacity(64 * 1024, f.take(budget));
    let mut buf = Vec::new();
    let mut b = Builder {
        client: Some(Client::of(&path.to_string_lossy())),
        expected: path
            .file_name()
            .and_then(|n| crate::client::codex_session(&n.to_string_lossy())),
        ..Builder::default()
    };
    let mut read = 0u64;
    loop {
        match read_line_bounded(&mut r, &mut buf, MAX_LINE_BYTES) {
            Err(e) => return Probe::Unreadable(format!("it cannot be read: {e}")),
            Ok(LineRead::Eof) => break,
            Ok(LineRead::TooLong) => {
                b.stats.lines += 1;
                b.stats.too_long += 1;
            }
            Ok(LineRead::Line) => {
                b.stats.lines += 1;
                read += buf.len() as u64 + 1;
                b.line(&buf);
                if let Some(why) = b.codex.not_the_persons.take() {
                    return Probe::NotThePersons(why);
                }
                // Codex: a user message is typed only when its turn says so.
                if b.any_user && (b.client != Some(Client::Codex) || !b.candidates.is_empty()) {
                    return Probe::Readable;
                }
            }
        }
    }
    if read < size.min(budget) || size > budget {
        return Probe::Undecided;
    }
    match b.finish() {
        Ok(_) => Probe::Readable,
        Err(TranscriptError::Unreadable(r)) => Probe::Unreadable(r),
        Err(TranscriptError::Io(e)) => Probe::Unreadable(format!("it cannot be read: {e}")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// A typed message line of the current format.
    pub fn typed(text: &str, ts: &str) -> String {
        json!({
            "type": "user", "uuid": "u", "parentUuid": null, "timestamp": ts,
            "cwd": "/model/project", "version": "2.1.4", "isSidechain": false,
            "origin": {"kind": "human", "promptSource": "typed"},
            "message": {"role": "user", "content": text}
        })
        .to_string()
    }

    /// An assistant line with text and, optionally, a file written.
    pub fn reply(text: &str, ts: &str, file: Option<&str>) -> String {
        let mut content = vec![
            json!({"type": "thinking", "thinking": "SECRET THINKING"}),
            json!({"type": "text", "text": text}),
        ];
        if let Some(f) = file {
            content.push(json!({"type": "tool_use", "name": "Write", "input": {"file_path": f, "content": "x"}}));
        }
        json!({
            "type": "assistant", "timestamp": ts, "isSidechain": false,
            "message": {"role": "assistant", "content": content}
        })
        .to_string()
    }

    fn read(lines: &[String]) -> Result<Transcript, TranscriptError> {
        let text = lines.join("\n");
        read_transcript(text.as_bytes(), u64::MAX, MAX_LINE_BYTES, None)
    }

    /// A message typed while the assistant was working, as the client
    /// writes it: an attachment, with a rendered copy.
    pub fn queued(prompt: serde_json::Value, mode: &str, kind: &str, ts: &str) -> String {
        json!({
            "type": "attachment", "uuid": "a", "timestamp": "2026-12-10T23:59:59Z",
            "isSidechain": false,
            "attachment": {
                "type": "queued_command", "prompt": prompt, "commandMode": mode,
                "origin": {"kind": kind}, "timestamp": ts, "humanTurn": kind == "human"
            },
            "rendered": [{"type": "text", "text": format!("RENDERED {prompt}")}]
        })
        .to_string()
    }

    /// The tool result after a queued message: the client's echo of it.
    pub fn echo(text: &str, ts: &str) -> String {
        json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": [
            {"type": "tool_result", "content": format!("ok\nThe user sent a new message while you were working:\n{text}")}
        ]}})
        .to_string()
    }

    #[test]
    fn messages_typed_while_the_assistant_worked_are_counted_once() {
        let lines = vec![
            typed("Mach den Plan.", "2026-12-10T09:00:00Z"),
            reply("Ich lege los.", "2026-12-10T09:00:05Z", None),
            queued(
                json!("und nimm den kurzen weg. danke."),
                "prompt",
                "human",
                "2026-12-10T09:00:20Z",
            ),
            echo("und nimm den kurzen weg. danke.", "2026-12-10T09:00:21Z"),
            // A task notification is the machine's, not the person's.
            queued(
                json!("<task-notification>done</task-notification>"),
                "task-notification",
                "task-notification",
                "2026-12-10T09:00:30Z",
            ),
            // A prompt of a shape the reader does not know is counted as
            // unparsable, never read as words.
            queued(
                json!({"odd": "UNKNOWN SHAPE"}),
                "prompt",
                "human",
                "2026-12-10T09:00:40Z",
            ),
            // Text blocks are read as a user line's are.
            queued(
                json!([{"type": "text", "text": "auch das."}, {"type": "image"}]),
                "prompt",
                "human",
                "2026-12-10T09:00:50Z",
            ),
            reply("Fertig.", "2026-12-10T09:01:00Z", None),
            typed("Gut.", "2026-12-10T09:02:00Z"),
        ];
        let t = read(&lines).unwrap();
        let shown: Vec<String> = t.messages.iter().map(TypedMessage::display).collect();
        assert_eq!(
            shown,
            [
                "Mach den Plan.",
                "und nimm den kurzen weg. danke.",
                "auch das.[image]",
                "Gut."
            ],
            "{:?}",
            t.stats
        );
        let m = t.message(2).unwrap();
        assert!(m.queued && !t.message(1).unwrap().queued);
        // The attachment's own time, not the line's.
        assert_eq!(m.time.as_deref(), Some("2026-12-10T09:00:20.000Z"));
        assert_eq!(m.asked.as_deref(), Some("Ich lege los."));
        assert_eq!(t.message(3).unwrap().reply.as_deref(), Some("Fertig."));
        assert!(m.holds_quote("und nimm den kurzen weg."));
        assert_eq!(t.stats.unparsable, 1);
        let all = format!("{t:?}");
        assert!(!all.contains("RENDERED") && !all.contains("UNKNOWN SHAPE"));
        assert!(!all.contains("task-notification>done"));
        // The echo in the tool result is never a message, in the older
        // format either.
        let older = vec![
            json!({"type": "user", "timestamp": "2026-12-10T09:00:00Z", "message": {"role": "user", "content": "Los."}}).to_string(),
            queued(json!("weiter so."), "prompt", "human", "2026-12-10T09:00:20Z"),
            echo("weiter so.", "2026-12-10T09:00:21Z"),
        ];
        let t = read(&older).unwrap();
        assert_eq!(t.format, TranscriptFormat::NoTypedMarker);
        assert_eq!(t.messages.len(), 2);
        // An attachment and a queued user line are two messages, also with
        // the same words (a second "ok"); only the attachment is new in the
        // count. An image without text counts as an image-only user line.
        let again = vec![
            queued(json!("ok."), "prompt", "human", "2026-12-10T09:00:20Z"),
            json!({"type": "user", "timestamp": "2026-12-10T09:00:25Z", "origin": {"kind": "human", "promptSource": "queued"}, "message": {"content": "ok."}}).to_string(),
            queued(
                json!([{"type": "image", "source": {"type": "base64", "data": "AAAA"}}]),
                "prompt",
                "human",
                "2026-12-10T09:00:30Z",
            ),
            json!({"type": "user", "timestamp": "2026-12-10T09:00:35Z", "origin": {"kind": "human", "promptSource": "typed"}, "message": {"content": [{"type": "image", "source": {"type": "base64", "data": "AAAA"}}]}}).to_string(),
        ];
        let t = read(&again).unwrap();
        let shape: Vec<(String, bool)> =
            t.messages.iter().map(|m| (m.display(), m.queued)).collect();
        assert_eq!(
            shape,
            [
                ("ok.".to_string(), true),
                ("ok.".to_string(), false),
                ("[image]".to_string(), true),
                ("[image]".to_string(), false)
            ]
        );
        assert_eq!(t.messages[2].segments, t.messages[3].segments);
        // Another session's, and a side chain's, are not this session's.
        let mut side: serde_json::Value = serde_json::from_str(&queued(
            json!("SIDE"),
            "prompt",
            "human",
            "2026-12-10T09:00:20Z",
        ))
        .unwrap();
        side["isSidechain"] = json!(true);
        let mut foreign = side.clone();
        foreign["isSidechain"] = json!(false);
        foreign["sessionId"] = json!("other");
        let text = [
            json!({"type": "user", "sessionId": "mine", "origin": {"kind": "human", "promptSource": "typed"}, "message": {"content": "eigen."}}).to_string(),
            side.to_string(),
            foreign.to_string(),
        ]
        .join("\n");
        let t = read_transcript(text.as_bytes(), u64::MAX, MAX_LINE_BYTES, Some("mine")).unwrap();
        assert_eq!(t.messages.len(), 1);
        assert_eq!(t.stats.foreign_session, 1);
    }

    #[test]
    fn a_queued_prompt_is_read_only_from_known_shapes() {
        let att = |p: serde_json::Value, mode: &str, kind: &str| json!({"type": "queued_command", "prompt": p, "commandMode": mode, "origin": {"kind": kind}});
        assert_eq!(
            queued_prompt(&att(json!("ja."), "prompt", "human"), &mut Vec::new()),
            Some(Ok(vec![Segment::Own("ja.".into())]))
        );
        assert_eq!(
            queued_prompt(
                &att(json!("x"), "task-notification", "human"),
                &mut Vec::new()
            ),
            None
        );
        assert_eq!(
            queued_prompt(
                &att(json!("x"), "prompt", "task-notification"),
                &mut Vec::new()
            ),
            None
        );
        assert_eq!(
            queued_prompt(&att(json!(7), "prompt", "human"), &mut Vec::new()),
            Some(Err(()))
        );
        assert_eq!(
            queued_prompt(
                &att(
                    json!([{"type": "tool_result", "content": "x"}]),
                    "prompt",
                    "human"
                ),
                &mut Vec::new()
            ),
            Some(Err(()))
        );
        assert!(may_matter(
            br#"{"type":"attachment","attachment":{"type":"queued_command"}}"#
        ));
        assert!(!may_matter(
            br#"{"type":"attachment","attachment":{"type":"file"}}"#
        ));
        assert_eq!(
            trimmed(vec![
                Segment::Own(" ".into()),
                Segment::Own("a".into()),
                Segment::Own("b".into())
            ]),
            (vec![Segment::Own("ab".into())], false)
        );
    }

    #[test]
    fn typed_messages_and_turns() {
        let lines = vec![
            json!({"type": "file-history-snapshot", "snapshot": {}}).to_string(),
            typed("Wir machen das naechstes Jahr.", "2026-12-10T09:00:00Z"),
            reply("Notiert.", "2026-12-10T09:00:05Z", Some("C:/model/notes.md")),
            json!({"type": "user", "timestamp": "2026-12-10T09:00:06Z", "message": {"role": "user", "content": [{"type": "tool_result", "content": "Wir machen das naechstes Jahr. TOOL"}]}}).to_string(),
            reply("Erledigt.", "2026-12-10T09:00:07Z", None),
            typed("Und die Miete bleibt.", "2026-12-10T09:01:00Z"),
        ];
        let t = read(&lines).unwrap();
        assert_eq!(t.format, TranscriptFormat::Origin);
        assert_eq!(t.messages.len(), 2);
        let m = t.message(1).unwrap();
        assert_eq!(m.display(), "Wir machen das naechstes Jahr.");
        assert_eq!(m.reply.as_deref(), Some("Erledigt."));
        assert_eq!(m.files, ["C:/model/notes.md"]);
        assert!(m.holds_quote("machen  das\nnaechstes"));
        assert!(!m.holds_quote("machen das naechstes jahr"));
        assert!(!m.holds_quote("   "));
        assert_eq!(t.message(2).unwrap().position, 2);
        assert!(t.message(3).is_none());
        assert!(t.message(0).is_none());
        assert_eq!(t.first_time.as_deref(), Some("2026-12-10T09:00:00.000Z"));
        assert_eq!(t.last_time.as_deref(), Some("2026-12-10T09:01:00.000Z"));
        assert_eq!(t.stats.skipped, 1);
        // Thinking never reaches the result.
        assert!(!format!("{t:?}").contains("SECRET THINKING"));
    }

    #[test]
    fn notifications_summaries_meta_and_side_chains_are_not_typed() {
        let base = |extra: serde_json::Value| {
            let mut v = json!({
                "type": "user", "timestamp": "2026-12-10T09:00:00Z",
                "origin": {"kind": "human", "promptSource": "typed"},
                "message": {"role": "user", "content": "SAID BY SOMEONE ELSE"}
            });
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v.to_string()
        };
        let lines = vec![
            base(json!({"origin": {"kind": "task-notification"}})),
            base(json!({"origin": {"kind": "human", "promptSource": "system"}})),
            base(json!({"origin": {"kind": "human"}})),
            base(json!({"isMeta": true})),
            base(json!({"isCompactSummary": true})),
            base(json!({"isSidechain": true})),
            typed("mine", "2026-12-10T09:05:00Z"),
        ];
        let t = read(&lines).unwrap();
        assert_eq!(t.messages.len(), 1);
        assert_eq!(t.messages[0].display(), "mine");
        assert_eq!(t.stats.human_unknown_source, 2);
        // Queued counts as typed; a top-level promptSource is read too.
        let q = json!({"type": "user", "origin": {"kind": "human"}, "promptSource": "queued", "message": {"content": "queued words"}}).to_string();
        let t = read(&[q]).unwrap();
        assert_eq!(t.messages.len(), 1);
    }

    #[test]
    fn pasted_and_injected_blocks_are_not_own_words() {
        let s = segments_of(
            "Mein Satz. <pasted_content source=\"x\">FREMDER TEXT</pasted_content> Weiter. <system-reminder>INJ</system-reminder>",
        );
        assert_eq!(
            s,
            vec![
                Segment::Own("Mein Satz. ".into()),
                Segment::Pasted(12),
                Segment::Own(" Weiter. ".into()),
                Segment::Injected(3),
            ]
        );
        // Unclosed: the rest is not own.
        assert_eq!(
            segments_of("a <pasted_content>rest"),
            vec![Segment::Own("a ".into()), Segment::Pasted(4)]
        );
        // Self-closing, and a longer tag name is not the block.
        assert_eq!(
            segments_of("<pasted_content id=1/>b <pasted_contents>c"),
            vec![
                Segment::Pasted(0),
                Segment::Own("b <pasted_contents>c".into())
            ]
        );
        let m = TypedMessage {
            position: 1,
            time: None,
            segments: s,
            pastes: Vec::new(),
            cut: false,
            asked: None,
            asked_from: None,
            reply: None,
            reply_chars: 0,
            files: vec![],
            files_more: 0,
            named: vec![],
            named_more: 0,
            unresolved: 0,
            read: Vec::new(),
            read_more: 0,
            handed: Vec::new(),
            pages: Vec::new(),
            folders: vec![],
            until: None,
            queued: false,
            taken_back: false,
            start: 0,
            end: 0,
        };
        assert!(m.holds_quote("Mein Satz."));
        assert!(!m.holds_quote("FREMDER TEXT"));
        assert!(!m.holds_quote("Satz. FREMDER"));
        assert_eq!(
            m.display(),
            "Mein Satz. [pasted text, 12 characters] Weiter. [injected text, 3 characters]"
        );
    }

    #[test]
    fn the_older_format_is_marked() {
        let line = |c: &str| {
            json!({"type": "user", "timestamp": "2026-12-01T10:00:00Z", "message": {"role": "user", "content": c}}).to_string()
        };
        let lines = vec![
            line("<command-name>/clear</command-name>"),
            line("Wir kuendigen zum Jahresende."),
            reply("Gut.", "2026-12-01T10:00:02Z", None),
        ];
        let t = read(&lines).unwrap();
        assert_eq!(t.format, TranscriptFormat::NoTypedMarker);
        assert_eq!(t.messages.len(), 1);
        assert_eq!(t.messages[0].reply.as_deref(), Some("Gut."));
        assert!(starts_with_tag("  <local-command-stdout>x"));
        assert!(!starts_with_tag("<3 you"));
        assert!(!starts_with_tag("no tag"));
    }

    #[test]
    fn unreadable_files_say_why() {
        let e = read(&[]).unwrap_err().to_string();
        assert!(e.contains("empty"), "{e}");
        let e = read(&["not json".into(), "{broken".into()])
            .unwrap_err()
            .to_string();
        assert!(e.contains("none of its 2 lines"), "{e}");
        let e = read(&[
            json!({"type": "mode", "x": 1}).to_string(),
            json!({"type": "brand-new-type"}).to_string(),
        ])
        .unwrap_err()
        .to_string();
        assert!(e.contains("no `user` line"), "{e}");
        assert!(e.contains("brand-new-type 1"), "{e}");
    }

    #[test]
    fn lines_are_read_with_a_bounded_buffer() {
        let long = format!(
            "{{\"type\":\"api-request-blob\",\"x\":\"{}\"}}",
            "y".repeat(5000)
        );
        let text = format!(
            "{long}\n{}\n{long}\n",
            typed("kurz", "2026-12-10T09:00:00Z")
        );
        let t = read_transcript(text.as_bytes(), u64::MAX, 1024, None).unwrap();
        assert_eq!(t.stats.too_long, 2);
        assert_eq!(t.messages.len(), 1);
        assert!(t.stats.buffer_peak <= 1024 * 2, "{}", t.stats.buffer_peak);
        // A limit: only the stamped bytes are read.
        let first = typed("eins", "2026-12-10T09:00:00Z");
        let text = format!("{first}\n{}\n", typed("zwei", "2026-12-10T09:01:00Z"));
        let t = read_transcript(text.as_bytes(), first.len() as u64 + 1, 1 << 20, None).unwrap();
        assert_eq!(t.messages.len(), 1);
        // A line without newline at the end is read.
        let mut c = std::io::Cursor::new(b"ab\ncd".to_vec());
        let mut buf = Vec::new();
        assert_eq!(
            read_line_bounded(&mut c, &mut buf, 10).unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"ab");
        assert_eq!(
            read_line_bounded(&mut c, &mut buf, 10).unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"cd");
        assert_eq!(
            read_line_bounded(&mut c, &mut buf, 10).unwrap(),
            LineRead::Eof
        );
    }

    #[test]
    fn probing_stops_early_and_decides_small_files() {
        let tmp = tempfile::tempdir().unwrap();
        let ok = tmp.path().join("a.jsonl");
        std::fs::write(&ok, typed("x", "2026-12-10T09:00:00Z")).unwrap();
        assert_eq!(probe(&ok, 1 << 20), Probe::Readable);
        let bad = tmp.path().join("b.jsonl");
        std::fs::write(&bad, "{\"type\":\"mode\"}\n").unwrap();
        assert!(matches!(probe(&bad, 1 << 20), Probe::Unreadable(_)));
        let big = tmp.path().join("c.jsonl");
        std::fs::write(&big, "{\"type\":\"mode\"}\n".repeat(100)).unwrap();
        assert_eq!(probe(&big, 50), Probe::Undecided);
        assert!(matches!(
            probe(&tmp.path().join("missing.jsonl"), 10),
            Probe::Unreadable(_)
        ));
        assert!(read_transcript_file(&ok, u64::MAX, Some("a")).is_ok());
        assert_eq!(
            utc("2026-12-10T10:00:00+01:00").unwrap(),
            "2026-12-10T09:00:00.000Z"
        );
        assert!(utc("yesterday").is_none());
        assert_eq!(collapse("  a \n\t b "), "a b");
        assert_eq!(TranscriptFormat::Origin.as_str(), "origin");
    }

    fn msg(text: &str) -> TypedMessage {
        TypedMessage {
            position: 1,
            time: None,
            segments: segments_of(text),
            pastes: Vec::new(),
            cut: false,
            asked: None,
            asked_from: None,
            reply: None,
            reply_chars: 0,
            files: vec![],
            files_more: 0,
            named: vec![],
            named_more: 0,
            unresolved: 0,
            read: Vec::new(),
            read_more: 0,
            handed: Vec::new(),
            pages: Vec::new(),
            folders: vec![],
            until: None,
            queued: false,
            taken_back: false,
            start: 0,
            end: 0,
        }
    }

    /// Item 1 of the review: a quote is whole sentences, never a part that
    /// says the opposite; a short message is quoted whole.
    #[test]
    fn a_quote_is_whole_sentences_of_the_message() {
        let filler = "Das Wetter war heute lang und grau, und wir haben viel ueber alles Moegliche geredet, ueber Arbeit, Familie und den Garten hinter dem Haus. ".repeat(2);
        let m = msg(&format!(
            "{filler}Wir kuendigen den Vertrag nicht. Das bleibt so!\n- Erstens: der Stellplatz bleibt\n2) Zweitens nichts"
        ));
        assert!(m.own_chars() > WHOLE_MESSAGE_CHARS);
        // The negation cut off: refused, the whole sentence shown.
        assert_eq!(
            m.check_quote("kuendigen den Vertrag"),
            QuoteCheck::NotWholeSentences {
                enclosing: "Wir kuendigen den Vertrag nicht.".into()
            }
        );
        assert_eq!(
            m.check_quote("Wir kuendigen den Vertrag nicht."),
            QuoteCheck::Sentences {
                before: "Das Wetter war heute lang und grau, und wir haben viel ueber alles Moegliche geredet, ueber Arbeit, Familie und den Garten hinter dem Haus.".into(),
                after: "Das bleibt so!".into(),
                short: false
            }
        );
        assert!(matches!(
            m.check_quote("Wir kuendigen den Vertrag nicht. Das bleibt so!"),
            QuoteCheck::Sentences { .. }
        ));
        // A line break and a list marker start a sentence; a line ends one.
        assert_eq!(
            m.check_quote("Erstens: der Stellplatz bleibt"),
            QuoteCheck::Sentences {
                before: "Das bleibt so!".into(),
                after: "2) Zweitens nichts".into(),
                short: false
            }
        );
        assert!(matches!(
            m.check_quote("- Erstens: der Stellplatz bleibt"),
            QuoteCheck::Sentences { .. }
        ));
        assert_eq!(m.check_quote("Zweitens nichts"), QuoteCheck::TooShort);
        assert_eq!(m.check_quote("Das bleibt so!"), QuoteCheck::TooShort);
        assert_eq!(
            m.check_quote("Wir kuendigen den Vertrag"),
            QuoteCheck::NotWholeSentences {
                enclosing: "Wir kuendigen den Vertrag nicht.".into()
            }
        );
        assert_eq!(m.check_quote("Wir verkaufen"), QuoteCheck::NotFound);
        // A short message is quoted whole.
        let short = msg("Ja, aber nur bis Ende Maerz. Danach nicht.");
        assert_eq!(
            short.check_quote("Ja, aber nur bis Ende Maerz."),
            QuoteCheck::QuoteWhole {
                message: "Ja, aber nur bis Ende Maerz. Danach nicht.".into()
            }
        );
        assert_eq!(
            short.check_quote("Ja, aber nur  bis Ende Maerz.\nDanach nicht."),
            QuoteCheck::Whole
        );
        assert_eq!(msg("ja").check_quote("ja"), QuoteCheck::Whole);
        assert_eq!(msg("ja").check_quote(" "), QuoteCheck::NotFound);
        // A number's dot is no sentence end.
        let n = msg(&format!(
            "{filler}Die Rate ist 512.40 Euro im Monat ab jetzt."
        ));
        assert!(matches!(
            n.check_quote("40 Euro im Monat ab jetzt."),
            QuoteCheck::NotWholeSentences { .. }
        ));
        assert_eq!(list_marker("12. x"), 4);
        assert_eq!(list_marker("x"), 0);
        assert!(ends_with_mark("so.\""));
    }

    /// The sentence rule of the second review, one example per case: each
    /// reversal is refused in a message over 200 characters.
    #[test]
    fn the_sentence_rule_keeps_reversals_whole() {
        let filler = "Wir haben lange ueber die Wohnung, den Keller, den Garten und die Nachbarn im zweiten Stock gesprochen, und ueber das Treppenhaus. ".repeat(2);
        let long = |s: &str| msg(&format!("{filler}{s}"));
        let refused = |m: &TypedMessage, q: &str| {
            !matches!(
                m.check_quote(q),
                QuoteCheck::Whole | QuoteCheck::Sentences { .. }
            )
        };
        // An abbreviation chain followed by lowercase.
        let s = "Ich will auf keinen Fall, dass wir z.B. den Mietvertrag k\u{fc}ndigen.";
        assert_eq!(sentences(s), [s]);
        assert!(refused(&long(s), "den Mietvertrag k\u{fc}ndigen."));
        // A question is not a decision.
        let s = "Den Stromvertrag k\u{fc}ndigen? Auf keinen Fall.";
        assert_eq!(
            sentences(s),
            ["Den Stromvertrag k\u{fc}ndigen?", "Auf keinen Fall."]
        );
        assert_eq!(
            long(s).check_quote("Den Stromvertrag k\u{fc}ndigen?"),
            QuoteCheck::Question
        );
        // A line break without an end mark joins.
        let s = "Ich will nicht\nden Leasingvertrag verl\u{e4}ngern.";
        assert_eq!(
            sentences(s),
            ["Ich will nicht den Leasingvertrag verl\u{e4}ngern."]
        );
        assert!(refused(&long(s), "den Leasingvertrag verl\u{e4}ngern."));
        // A date's dot.
        let s = "Nicht vor dem 1. Januar k\u{fc}ndigen wir den Stromvertrag.";
        assert_eq!(sentences(s), [s]);
        assert!(refused(
            &long(s),
            "Januar k\u{fc}ndigen wir den Stromvertrag."
        ));
        // An ellipsis, and lowercase after it.
        let s = "Wir k\u{fc}ndigen den Vertrag... aber nur, wenn die Miete steigt.";
        assert_eq!(sentences(s), [s]);
        assert!(refused(&long(s), "Wir k\u{fc}ndigen den Vertrag..."));
        assert!(refused(&long(s), "Wir k\u{fc}ndigen den Vertrag"));
        assert_eq!(
            sentences("Wir k\u{fc}ndigen\u{2026} Morgen mehr."),
            ["Wir k\u{fc}ndigen\u{2026} Morgen mehr."]
        );
        // Abbreviations of the list, and dotted chains.
        for a in [
            "ca.", "Nr.", "bzw.", "ggf.", "evtl.", "inkl.", "vgl.", "usw.", "etc.", "Str.", "Tel.",
            "Abs.", "Art.", "d.h.", "u.a.", "e.g.", "i.e.",
        ] {
            assert!(!ends_with_mark(&format!("Siehe {a}")), "{a}");
        }
        assert!(
            ends_with_mark("Wir bleiben.")
                && ends_with_mark("Wirklich?")
                && ends_with_mark("Ja!\u{bb}")
        );
        assert!(!ends_with_mark("Am 3.") && !ends_with_mark("nicht"));
        // A blank line ends a sentence; a list marker after a line break does.
        assert_eq!(sentences("Erstens\n\nZweitens"), ["Erstens", "Zweitens"]);
        assert_eq!(
            sentences("Liste\n- eins\n- zwei"),
            ["Liste", "- eins", "- zwei"]
        );
        assert!(
            !boundary("Liste", "eins", 1)
                && boundary("Liste", "- eins", 1)
                && boundary("Liste", "eins", 2)
        );
        // A lowercase word after the mark starts a sentence too (see
        // lowercase_writing_is_cut_into_sentences); a symbol token belongs
        // before.
        assert_eq!(sentences("Gut. und weiter."), ["Gut.", "und weiter."]);
        assert_eq!(
            sentences("Wir k\u{fc}ndigen. \u{1f642} Das steht fest. :-( Leider."),
            [
                "Wir k\u{fc}ndigen. \u{1f642}",
                "Das steht fest. :-(",
                "Leider."
            ]
        );
        let m = long("Wir k\u{fc}ndigen den Mietvertrag zum Mai. :-( Leider geht es nicht anders.");
        assert!(refused(&m, "Wir k\u{fc}ndigen den Mietvertrag zum Mai."));
        assert!(!refused(
            &m,
            "Wir k\u{fc}ndigen den Mietvertrag zum Mai. :-("
        ));
        assert_eq!(ABBREVIATIONS.len(), 13);
        assert_eq!(tail_chars("abc", CONTEXT_CHARS), "abc");
    }

    /// A person who writes without capitals is cut into sentences: an end
    /// mark and a space end one before a lowercase word too, except after a
    /// number, a single letter or initial, a dotted chain or an
    /// abbreviation. Every cut of the earlier rule stays.
    #[test]
    fn lowercase_writing_is_cut_into_sentences() {
        let real = "x would have been one large project. so would have been y. would you agree on the granularity?";
        assert_eq!(
            sentences(real),
            [
                "x would have been one large project.",
                "so would have been y.",
                "would you agree on the granularity?"
            ]
        );
        // A short message closing with a question: the statement before it
        // is quoted, the question kept as the sentence after.
        let m = msg(real);
        let statement = "x would have been one large project. so would have been y.";
        assert_eq!(
            m.check_quote(statement),
            QuoteCheck::Sentences {
                before: String::new(),
                after: "would you agree on the granularity?".into(),
                short: false
            }
        );
        assert_eq!(
            m.check_quote("x would have been one large project."),
            QuoteCheck::QuoteWhole {
                message: statement.into()
            }
        );
        assert_eq!(m.check_quote(real), QuoteCheck::Question);
        assert_eq!(statement_of("ja? nein?"), None);
        assert_eq!(statement_of("ja. nein."), None);
        // A closing question within the sentence: a dash, a line break, and
        // after an earlier sentence, whose reversal is not left out.
        for (text, statement, question) in [
            (
                "yes to all - what makes it live from the X?",
                "yes to all",
                "what makes it live from the X?",
            ),
            (
                "ja, so machen\nwann ist es live?",
                "ja, so machen",
                "wann ist es live?",
            ),
            (
                "We cancel. no, we keep it - what does it cost? And when is it due?",
                "We cancel. no, we keep it",
                "what does it cost? And when is it due?",
            ),
        ] {
            let after = question.to_string();
            let asked = QuoteCheck::Sentences {
                before: String::new(),
                after,
                short: false,
            };
            assert_eq!(msg(text).check_quote(statement), asked);
            assert_eq!(msg(text).check_quote(text), QuoteCheck::Question);
            let message = statement.to_string();
            let part = &statement[..3];
            assert_eq!(
                msg(text).check_quote(part),
                QuoteCheck::QuoteWhole { message }
            );
        }
        // One question stays one: no part of it can be quoted.
        for (text, part) in [
            ("should we cancel, yes or no?", "should we cancel"),
            ("keep the car - or not?", "keep the car"),
            ("ja so machen wann ist es live?", "ja so machen"),
        ] {
            assert!(matches!(
                msg(text).check_quote(part),
                QuoteCheck::PartOfQuestion { question, whole: true } if question == text
            ));
        }
        // The message as it was typed, and half of it that says more.
        let real = msg("yes to all - what makes it live from the codex pr?");
        assert!(matches!(
            real.check_quote("yes to all"),
            QuoteCheck::Sentences { short: false, .. }
        ));
        for text in [
            "yes, but only if the rent stays, ok?",
            "yes - but what does it cost?",
            "ja, aber nur wenn die Miete bleibt, ok?",
            "yes, can we do it only if he pays?",
            "yes - is that fine unless he objects?",
            "ja - geht das auch, wenn er nicht zahlt?",
        ] {
            for q in ["yes", "yes.", "ja", "yes, but only if the rent stays"] {
                let c = msg(text).check_quote(q);
                assert!(
                    matches!(c, QuoteCheck::NotFound | QuoteCheck::PartOfQuestion { .. }),
                    "{text}: {q}: {c:?}"
                );
            }
        }
        // A question in a sentence of its own: only its length is told, not
        // whether it limits the statement.
        for (text, q, held) in [
            (
                "Yes, cancel the contract. Do you know if I need to sign?",
                "Yes, cancel the contract.",
                false,
            ),
            (
                "Ja, passt. Aber wann kommt die Rechnung?",
                "Ja, passt.",
                false,
            ),
            ("Ja, passt. Aber was wenn es regnet?", "Ja, passt.", false),
            ("Ja, passt. Und bei Regen?", "Ja, passt.", true),
            ("yes - what does it cost? And if it rains?", "yes", false),
            ("yes - what does it cost? And in May?", "yes", true),
        ] {
            let c = msg(text).check_quote(q);
            assert!(
                matches!(c, QuoteCheck::Sentences { short, .. } if short == held),
                "{c:?}"
            );
        }
        let limited = msg("yes, but only if the rent stays - what does it cost?");
        assert!(matches!(
            limited.check_quote("yes"),
            QuoteCheck::QuoteWhole { .. }
        ));
        // In a long message too, where the statement is long enough.
        let filler = "Wir haben lange ueber die Wohnung, den Keller und den Garten gesprochen, und ueber das Treppenhaus. ".repeat(2);
        let long = msg(&format!(
            "{filler}Morgen mehr. We keep the car for a year - what does the insurance cost?"
        ));
        assert_eq!(
            long.check_quote("We keep the car for a year"),
            QuoteCheck::Sentences {
                before: "Morgen mehr.".into(),
                after: "what does the insurance cost?".into(),
                short: false
            }
        );
        for part in ["keep the car for a year", "We keep the car for a"] {
            assert_eq!(
                long.check_quote(part),
                QuoteCheck::NotWholeSentences {
                    enclosing: "We keep the car for a year".into()
                }
            );
        }
        // In a long message, each lowercase sentence stands alone.
        let filler = "wir haben lange ueber die wohnung, den keller, den garten und die nachbarn im zweiten stock gesprochen, und ueber das treppenhaus. ".repeat(2);
        let long = msg(&format!(
            "{filler}den stellplatz behalten wir. das auto verkaufen wir? nein."
        ));
        assert!(matches!(
            long.check_quote("den stellplatz behalten wir."),
            QuoteCheck::Sentences { .. }
        ));
        // The guards: a number, a single letter or initial, a dotted chain,
        // an abbreviation of either list; each stays inside its sentence.
        for s in [
            "wir ziehen am 5. dezember um.",
            "es sind 1. 200 stueck und nicht mehr.",
            "das macht herr M. meier fuer uns.",
            "plan B. wird es nicht.",
            "die kosten, s. unten, u. a. die miete.",
            "wir nehmen z. b. den kleinen, d. h. den alten.",
            "wir nehmen z.B. den kleinen.",
            "das kostet ca. zwanzig euro.",
            "siehe nr. drei und weiter.",
            "bzw. ggf. inkl. usw. etc. sind keine enden.",
            "kosten max. zwanzig und min. zehn euro.",
            "kombi vs. suv ist die frage.",
            "wir fragen dr. meier und prof. schulz.",
            "use e.g. this one, i.e. the old one.",
            "wir zahlen höchstens 50 eur. pro tag, nicht pro woche",
            "3 hrs. per week",
            "es kostet 20 chf. pro monat und 10 usd. extra.",
            "der sack wiegt 25 kg. pro stueck.",
            "2 std. und 30 min. pro woche.",
        ] {
            assert_eq!(sentences(s), [s], "{s}");
        }
        // Before a capital, a unit still ends a sentence.
        assert!(boundary("Wir zahlen 50 EUR.", "Dann ist Schluss.", 0));
        assert!(ends_before_lowercase("gut.") && ends_before_lowercase("wirklich?"));
        assert!(ends_before_lowercase("ja! :-)") && ends_before_lowercase("so.\""));
        assert!(!ends_before_lowercase("X.") && !ends_before_lowercase("siehe vs."));
        // "i." only before another dotted letter; elsewhere the English "i".
        assert_eq!(
            sentences("sam likes basil, so do i. put some more in there?"),
            ["sam likes basil, so do i.", "put some more in there?"]
        );
        for s in [
            "wir zahlen i. d. r. am ersten.",
            "herr weber i. h. v. zwanzig euro.",
            "das gilt (i. d. r.) nicht.",
        ] {
            assert_eq!(sentences(s), [s], "{s}");
        }
        assert!(!boundary("wir zahlen i.", "d. r. am ersten", 0));
        assert!(boundary("so do i.", "put it in", 0) && ends_before_lowercase("so do i."));
        assert!(boundary("so do i.", "a pot is there", 0));
        assert!(!ends_before_lowercase("siehe s.") && ends_before_lowercase("been y."));
        assert!(!ends_before_lowercase("am 5.") && !ends_before_lowercase("nicht"));
        assert!(boundary("gut.", "und weiter", 0) && !boundary("plan B.", "wird", 0));
        // Before a capital, every cut of the earlier rule stays.
        assert!(boundary("Plan B.", "Dann gehen wir.", 0));
        assert!(boundary("Wir fragen Dr.", "Meier sagt nein.", 0));
        assert!(boundary("Das sind max.", "Mehr nicht.", 0));
        assert_eq!(LOWERCASE_ABBREVIATIONS.len(), 44);
        // A statement whose next sentence takes it back says so.
        assert_eq!(
            msg("ja. oder doch nicht?").check_quote("ja."),
            QuoteCheck::Sentences {
                before: String::new(),
                after: "oder doch nicht?".into(),
                short: true
            }
        );
        assert!(matches!(
            long.check_quote("den stellplatz behalten wir."),
            QuoteCheck::Sentences { short: false, .. }
        ));
    }

    /// Of what follows a quote the beginning and the end are kept, with `...`
    /// for the gap: a question of 300 characters that ends in "right?" shows
    /// it, two that are too long together show the end of the second, and a
    /// short one between them is kept alone.
    #[test]
    fn what_follows_a_quote_keeps_its_end() {
        let quote = "We sell the red chair in May.";
        let after = |next: &str| {
            let m = msg(&format!(
                "{}{quote} {next}",
                "It rained all day. ".repeat(12)
            ));
            match m.check_quote(quote) {
                QuoteCheck::Sentences { after, short, .. } => (after, short),
                c => panic!("{c:?}"),
            }
        };
        let ends = |s: &str| {
            let (n, half) = (s.chars().count(), CONTEXT_CHARS / 2);
            let head: String = s.chars().take(half).collect();
            let tail: String = s.chars().skip(n - half).collect();
            format!("{head}...{tail}")
        };
        let long = format!(
            "does the shop{} have a stand for it, right?",
            " on the corner".repeat(18)
        );
        assert_eq!(after(&long), (ends(&long), false));
        assert!(after(&long).0.ends_with("have a stand for it, right?"));
        // As long as may be, and one more; characters, not bytes.
        let fits = format!("kostet {}?", "\u{fc}".repeat(CONTEXT_CHARS - 8));
        assert_eq!(after(&fits), (fits.clone(), true));
        let over = format!("was kostet {} denn?", "\u{fc}".repeat(CONTEXT_CHARS - 16));
        assert_eq!(over.chars().count(), CONTEXT_CHARS + 1);
        assert_eq!(after(&over), (ends(&over), false));
        // Several questions, and a sentence that is none.
        let two = format!(
            "what does the van{} cost? and who drives it home?",
            " with a lift".repeat(18)
        );
        assert_eq!(after(&two), (ends(&two), false));
        let none = format!("The blue one{} stays.", " with the arms".repeat(18));
        assert_eq!(after(&none), (ends(&none), false));
        // The short one that holds it back is always seen.
        let much = "what does the van with the lift cost for a day in the second week of May when it rains?";
        let gap = format!("{much} {much} oder nicht? {much} {much}");
        assert_eq!(after(&gap), ("oder nicht?".to_string(), true));
        let first = format!("oder nicht? {much} {much} {much}");
        assert_eq!(after(&first), (ends(&first), true));
        let last = format!("{much} {much} {much} oder nicht?");
        assert_eq!(after(&last), (ends(&last), true));
    }

    /// Whether one of the questions directly after a statement has at most
    /// three words, in a short message and in a long one, also when it is not
    /// the first; what it means is not looked at.
    #[test]
    fn a_short_question_after_a_statement_is_told_apart() {
        let filler = "we talked about the balcony and the two old chairs for a long while. ";
        let statement = "sam likes basil, so do i.";
        for (questions, short) in [
            ("right?", true),
            ("oder?", true),
            ("is that fine?", true),
            ("ist das ok?", true),
            ("is that fine now?", false),
            ("ist das so ok?", false),
            // A symbol is no word, wherever it stands.
            ("is that \u{1f33f} fine? \u{1f642}", true),
            ("is that - fine?", true),
            ("is that fine now? \u{1f642}", false),
            ("put some more in there?", false),
            ("was kostet ein topf davon?", false),
            ("would you agree on that?", false),
            ("does it need sun? is there any dish that needs it?", false),
            ("does it need sun? right?", true),
            ("does it need sun? how much water? or not?", true),
            ("wie viel wasser braucht es? oder doch nicht?", true),
            // What stands behind a sentence that is no question does not
            // follow the statement.
            ("does it need sun? it is cloudy. right?", false),
        ] {
            let brief = format!("{statement} {questions}");
            let long = format!("{}{brief}", filler.repeat(3));
            for text in [&brief, &long] {
                if text == &brief && questions.contains("cloudy") {
                    continue;
                }
                let c = msg(text).check_quote(statement);
                assert!(
                    matches!(&c, QuoteCheck::Sentences { short: s, after, .. }
                        if *s == short && !after.is_empty()),
                    "{text}: {c:?}"
                );
            }
        }
        // A blank line ends the statement of a short message too.
        for (next, held) in [("put some more in there?", false), ("or not?", true)] {
            let c = msg(&format!("sam likes basil\n\n{next}")).check_quote("sam likes basil");
            assert!(
                matches!(c, QuoteCheck::Sentences { short, .. } if short == held),
                "{next}: {c:?}"
            );
        }
        // Across a pasted block: the next question is found there.
        for (next, held) in [("how big is it? right?", true), ("how big is it?", false)] {
            let text = format!(
                "{}{statement}\n<pasted_content>a label</pasted_content>\n{next}",
                filler.repeat(3)
            );
            let c = msg(&text).check_quote(statement);
            assert!(
                matches!(c, QuoteCheck::Sentences { short, .. } if short == held),
                "{next}: {c:?}"
            );
        }
        // "so do i." before a block ends a sentence, "i." before "d." none.
        for (next, quote, whole) in [
            (
                "put some more of it in there.",
                "put some more of it in there.",
                true,
            ),
            (
                "d. r. put some more of it in there.",
                "d. r. put some more of it in there.",
                false,
            ),
        ] {
            let text = format!(
                "{}{statement}\n<pasted_content>a label</pasted_content>\n{next}",
                filler.repeat(3)
            );
            let c = msg(&text).check_quote(quote);
            assert_eq!(matches!(c, QuoteCheck::Sentences { .. }), whole, "{c:?}");
        }
    }

    /// A dot after an amount ends the statement before a question, in a short
    /// message and in a long one; a day, an ordinal or a statement behind it
    /// leaves the sentence whole.
    #[test]
    fn a_question_after_an_amount_starts_a_sentence() {
        let filler = "we talked about the balcony and the two old chairs for a long while. ";
        for (statement, question) in [
            ("the rent for it is 950.", "can you add it?"),
            ("die miete ist jetzt 950.", "Kannst du das eintragen?"),
            ("the rent for it is 950 eur.", "can you add it?"),
            ("the rent for it is 950 \u{20ac}.", "can you add it?"),
            ("the rent for it is 9.50.", "can you add it?"),
            ("the rent for it is 1.200.", "can you add it?"),
            ("the rent for it is 12,5.", "can you add it?"),
            ("i started there in 2019.", "what do i need for the form?"),
            ("the flight is at 18:30.", "when do we leave?"),
            ("der hund wiegt 82 kg.", "wie viel futter braucht er?"),
        ] {
            for before in [String::new(), filler.repeat(3)] {
                let text = format!("{before}{statement} {question}");
                assert_eq!(
                    msg(&text).check_quote(statement),
                    QuoteCheck::Sentences {
                        before: before
                            .split_inclusive(". ")
                            .last()
                            .unwrap_or("")
                            .trim()
                            .into(),
                        after: question.into(),
                        short: false
                    },
                    "{text}"
                );
            }
        }
        for s in [
            "we meet on the 5. what is there to do?",
            "wir kommen am 5. was ist da?",
            "wir kommen am 3.10. was ist da?",
            "wir kommen am 31. wann geht es los?",
            "it costs 950 eur. per year, is that all of it?",
            "it costs 950. will he pay. who knows?",
            "wait a min. can you check the oven?",
        ] {
            assert_ne!(
                sentences(s)[0],
                s.split_inclusive(". ").next().unwrap().trim(),
                "{s}"
            );
        }
        assert!(!boundary("the rent is 950.", "can you add it?", 0));
    }

    /// The short question is among what is stored after a statement, also
    /// when it is not the first, or stands at the end of much text or in the
    /// middle of it.
    #[test]
    fn the_short_question_after_a_statement_is_shown() {
        let filler = "we talked about the balcony and the two old chairs for a long while. ";
        let far = format!("does it come{}?", " in a big box".repeat(16));
        for before in ["", &filler.repeat(3)] {
            for questions in [
                "how big is it? or not?".to_string(),
                format!("{far} or not?"),
                format!("{far} or not? {far}"),
            ] {
                let quote = "sam takes the wide desk.";
                let c = msg(&format!("{before}{quote} {questions}")).check_quote(quote);
                // A short message is no longer short with so long a question.
                assert!(
                    matches!(&c, QuoteCheck::Sentences { after, short: true, .. } if after.contains("or not?")),
                    "{c:?}"
                );
            }
        }
    }

    /// What a refusal names to be quoted instead is taken; where nothing can
    /// be quoted, none is named.
    #[test]
    fn a_proposed_quote_is_one_that_is_taken() {
        let filler = "we talked about the balcony and the two old chairs for a long while. ";
        let paste = "<pasted_content>a label</pasted_content>";
        let texts = [
            "keep the car - or not?".to_string(),
            "keep the car".into(),
            "keep the car. it runs well.".into(),
            "keep the car. what does it cost?".into(),
            "keep the car - what does it cost? and when?".into(),
            "should we keep the car? yes. right?".into(),
            "keep the car? or the van?".into(),
            "should we keep the car: yes or no?".into(),
            "keep the car :-) ok? :-)".into(),
            format!("keep the car\n{paste}\nfor a year."),
            format!("keep the car for a year.\n{paste}\nwhat is that?"),
            format!("{filler}{filler}{filler}we keep the car for a year. it runs well."),
            format!("{filler}{filler}{filler}we keep the car for a year - what does it cost?"),
            format!("{filler}{filler}{filler}should we keep the car for a year or sell it?"),
            format!("{filler}{filler}{filler}we keep the car for a year - or not?"),
            format!(
                "{filler}{filler}{filler}do we keep the car for a year? we keep the car for a year or two."
            ),
            format!(
                "{filler}{filler}{filler}we will not\n{paste}\nkeep the car for a year or two."
            ),
            format!("{filler}{filler}{filler}we keep the car for a year or\n{paste}\ntwo at most."),
            format!("{filler}{filler}{filler}\n- we keep the car for a year or two\n- ok?"),
            "keep the car\n\nput it in the garage?\n- or sell it?".into(),
        ];
        let (mut named, mut none) = (0, 0);
        for text in &texts {
            let m = msg(text);
            let own = m.own_text();
            let words: Vec<&str> = own.split(' ').collect();
            for a in 0..words.len() {
                for b in a + 1..=words.len() {
                    let quote = words[a..b].join(" ");
                    let to_send = match m.check_quote(&quote) {
                        QuoteCheck::QuoteWhole { message } => message,
                        QuoteCheck::NotWholeSentences { enclosing } => enclosing,
                        QuoteCheck::PartOfQuestion { .. } | QuoteCheck::Interrupted { .. } => {
                            none += 1;
                            continue;
                        }
                        _ => continue,
                    };
                    named += 1;
                    let c = m.check_quote(&to_send);
                    assert!(
                        matches!(c, QuoteCheck::Whole | QuoteCheck::Sentences { .. }),
                        "{text}: {quote}: {to_send}: {c:?}"
                    );
                }
            }
        }
        assert!(named > 100 && none > 100, "{named} {none}");
        assert_eq!(
            msg("keep the car - or not?").check_quote("keep the car"),
            QuoteCheck::PartOfQuestion {
                question: "keep the car - or not?".into(),
                whole: true
            }
        );
        assert_eq!(
            msg(&texts[13]).check_quote("we keep the car for a year"),
            QuoteCheck::PartOfQuestion {
                question: "should we keep the car for a year or sell it?".into(),
                whole: false
            }
        );
        // The statement is named, not the question that holds the same words.
        assert_eq!(
            msg(&texts[15]).check_quote("keep the car for a year"),
            QuoteCheck::NotWholeSentences {
                enclosing: "we keep the car for a year or two.".into()
            }
        );
        assert_eq!(
            msg(&texts[16]).check_quote("keep the car for a year"),
            QuoteCheck::Interrupted {
                around: "keep the car for a year or two.".into()
            }
        );
    }

    /// Item 4 of the review: every tagged block at block level is not the
    /// person's words; an open tag runs to the end; a paste holding its
    /// own closing tag ends at the last one.
    #[test]
    fn every_tagged_block_is_not_own_words() {
        assert_eq!(
            segments_of(
                "Mein Satz.\n<local-command-stdout>ANGEBLICH GESAGT</local-command-stdout>\nWeiter."
            ),
            vec![
                Segment::Own("Mein Satz.\n".into()),
                Segment::Injected(16),
                Segment::Own("\nWeiter.".into()),
            ]
        );
        // Unterminated: the rest of the message is not own.
        assert_eq!(
            segments_of("Hallo.\n<bash-input>rm -rf x\nWir kuendigen."),
            vec![Segment::Own("Hallo.\n".into()), Segment::Injected(23)]
        );
        // A paste that holds its own closing tag ends at the last one.
        let s = segments_of(
            "Vorher. <pasted_content>A </pasted_content> FREMD </pasted_content> Nachher.",
        );
        assert_eq!(
            s,
            vec![
                Segment::Own("Vorher. ".into()),
                Segment::Pasted(26),
                Segment::Own(" Nachher.".into()),
            ]
        );
        assert!(
            !msg("Vorher. <pasted_content>A </pasted_content> FREMD </pasted_content> Nachher.")
                .holds_quote("FREMD")
        );
        // With an id, as the client writes it today, only at the closing tag
        // with that id: a text pasted there cannot end its own block.
        let own = |s: &str| Segment::Own(s.into());
        assert_eq!(
            segments_of(
                "Eins. <pasted_content id=\"ab12\">A</pasted_content id=\"ab12\"> Zwei. <pasted_content id=\"cd34\">BC</pasted_content id=\"cd34\"> Drei."
            ),
            vec![
                own("Eins. "),
                Segment::Pasted(1),
                own(" Zwei. "),
                Segment::Pasted(2),
                own(" Drei."),
            ]
        );
        for inside in [
            "A</pasted_content> FREMD",
            "A</pasted_content id=\"cd34\"> FREMD",
            "A</pasted_content id=ab12> FREMD <pasted_content>",
        ] {
            let n = inside.chars().count();
            let paste = format!("<pasted_content id=\"ab12\">{inside}");
            assert_eq!(
                segments_of(&format!("{paste}</pasted_content id=\"ab12\"> Nachher.")),
                vec![Segment::Pasted(n), own(" Nachher.")],
                "{inside}"
            );
            // Without it: to the end.
            assert_eq!(segments_of(&paste), vec![Segment::Pasted(n)], "{inside}");
        }
        // Inline, an unknown tag is text; a known one is a block anywhere.
        assert_eq!(
            segments_of("Nimm <b>das</b> hier."),
            vec![Segment::Own("Nimm <b>das</b> hier.".into())]
        );
        assert_eq!(segments_of("  <x-y:z a=1/>"), vec![Segment::Injected(0)]);
        // A path in angle brackets is no tag.
        let path = "<C:/papers/my lease.pdf> says what?";
        assert_eq!(segments_of(path), vec![Segment::Own(path.into())]);
        assert_eq!(open_tag_at("<3", 0), None);
        assert_eq!(open_tag_at("<a.b c", 0), Some("a.b"));
        assert!(at_line_start("x\n  <", 4));
    }

    /// The own words of a text.
    fn own_words(text: &str) -> Vec<String> {
        let own = |s| match s {
            Segment::Own(t) => Some(t),
            _ => None,
        };
        let all: Vec<String> = segments_of(text).into_iter().filter_map(own).collect();
        all.join(" ").split_whitespace().map(String::from).collect()
    }

    /// A paste may hold the closing tag of a block before it: that block
    /// does not end there, and the rest of the paste stays a paste.
    #[test]
    fn no_block_ends_inside_a_paste() {
        let paste = |id: &str, t: &str| {
            format!("<pasted_content id=\"{id}\">{t}</pasted_content id=\"{id}\">")
        };
        for name in ["ide_opened_file", "system-reminder", "pasted_content"] {
            let evil = paste("ab12", &format!("A </{name}> FREMD."));
            // Closed before the paste, and never closed by the client.
            for closed in [format!("</{name}>"), String::new()] {
                let text = format!("<{name}>x{closed}\nLook at this.\n{evil} After.");
                assert_eq!(own_words(&text), ["After."], "{text}");
            }
            // Not even its opening tag has an end.
            let text = format!("<{name} {evil} After.");
            assert_eq!(own_words(&text), ["After."], "{text}");
            // One leads to the next, and to the end where a paste has none.
            let next = paste("cd34", "B </pasted_content id=\"ab12\"> FREMD.");
            let text = format!("<{name}>x</{name}> Look. {evil} And {next} After.");
            assert_eq!(own_words(&text), ["After."], "{text}");
            let open =
                format!("<{name}>x</{name}> Look. <pasted_content id=\"ab12\">A </{name}> B");
            assert!(own_words(&open).is_empty(), "{open}");
            // Without a foreign tag every word of theirs counts.
            let text = format!(
                "<{name} n=1>x</{name}> Look. {} After.",
                paste("ab12", "A <b>B</b>")
            );
            assert_eq!(own_words(&text), ["Look.", "After."], "{text}");
        }
        let two = format!(
            "One. {} Two. {} Three.",
            paste("ab12", "A"),
            paste("cd34", "B </pasted_content id=\"ab12\"> FREMD.")
        );
        assert_eq!(own_words(&two), ["One.", "Three."]);
    }

    /// A paste may quote the opening tag of another, or end in one that is
    /// cut off: it ends at its own closing tag all the same.
    #[test]
    fn a_tag_quoted_in_a_paste_takes_no_words_after_it() {
        for quoted in [
            "<pasted_content id=\"x\"> pp",
            "<pasted_content id=\"x\">",
            "<pasted_content id=\"x",
            "<pasted_content id=",
            "<pasted_content ",
            "<pasted_content> <pasted_content id=\"x\">",
        ] {
            let one = |id: &str| {
                format!("<pasted_content id=\"{id}\">pp {quoted}</pasted_content id=\"{id}\">")
            };
            let text = format!("ONE {} TWO", one("a1"));
            assert_eq!(own_words(&text), ["ONE", "TWO"], "{text}");
            let text = format!("ONE {} TWO {} THREE", one("a1"), one("b2"));
            assert_eq!(own_words(&text), ["ONE", "TWO", "THREE"], "{text}");
        }
        // Behind that paste a tag without a closing one counts as before,
        // also when a paste there closes the quoted tag.
        let text = "<note>x</note><pasted_content id=\"a1\">A </note> <pasted_content id=\"x\"> B</pasted_content id=\"a1\">\n<note><pasted_content id=\"b2\">C </pasted_content id=\"x\"> FREMD";
        assert!(own_words(text).is_empty(), "{:?}", own_words(text));
    }

    /// Very many paste tags in a block are read in no time: each looks only
    /// for a closing tag of its own.
    #[test]
    fn a_block_full_of_paste_tags_is_read_quickly() {
        let begun = std::time::Instant::now();
        let quoted = "<pasted_content id=\"x\">pp</pasted_content id=\"x\">".repeat(17_000);
        let bare = "<pasted_content>".repeat(60_000);
        for text in [
            format!("ONE <pasted_content id=\"a1\">{quoted}</pasted_content id=\"a1\"> TWO"),
            format!("ONE\n<note>{quoted}</note> TWO"),
            format!("ONE\n<note>{bare}</note> TWO"),
        ] {
            assert_eq!(own_words(&text), ["ONE", "TWO"]);
        }
        assert!(begun.elapsed().as_secs() < 10, "{:?}", begun.elapsed());
    }

    /// Many messages made of blocks, pastes and words, the pastes with tags
    /// of all the others in them: no word of a paste comes out as the
    /// person's, none that did not when a block could end anywhere, and the
    /// same as then when no tag is foreign. The one exception is a paste that
    /// holds the closing tag of an earlier one, id and all, and that the
    /// client did not close.
    #[test]
    fn made_up_messages_never_give_a_paste_away() {
        let mut seed = 0x2545_f491_u32;
        let mut pick = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        let ids = ["ab12", "cd34", "ef56"];
        let names = [
            "ide_opened_file",
            "system-reminder",
            "pasted_content",
            "note",
        ];
        let (mut lost, mut excepted) = (0, 0);
        for round in 0..20_000 {
            let foreign = round % 4 != 0;
            let mut text = String::new();
            let (mut pastes, mut given_up) = (0, false);
            for part in 0..2 + pick(5) {
                let name = names[pick(names.len())];
                match pick(if foreign { 5 } else { 3 }) {
                    0 => text += &format!(" own{part} "),
                    1 => text += &format!("\n<{name}>block{part}</{name}>"),
                    2 if pastes < ids.len() => {
                        let id = ids[pastes];
                        pastes += 1;
                        text += &format!("<pasted_content id=\"{id}\">");
                        let begin = text.len();
                        for k in 0..1 + pick(4) {
                            // Its own closing tag it cannot know.
                            let other = ids[(pastes + pick(2)) % ids.len()];
                            let tag = match pick(if foreign { 7 } else { 1 }) {
                                0 => String::new(),
                                1 | 2 => format!("</{name}>"),
                                3 => format!("</pasted_content id=\"{other}\">"),
                                4 => format!("\n<{name}>"),
                                5 => format!("<pasted_content id=\"{other}\">"),
                                _ => format!("\n</{}>", names[pick(names.len())]),
                            };
                            text += &format!(" paste{part}{k} {tag} paste{part}{k} ");
                        }
                        if foreign && pick(6) == 0 {
                            let of = |id| format!("</pasted_content id=\"{id}\">");
                            let mut earlier = ids[..pastes - 1].iter();
                            given_up |= earlier.any(|id| text[begin..].contains(&of(id)));
                        } else {
                            text += &format!("</pasted_content id=\"{id}\">");
                        }
                    }
                    3 => text += &format!("\n<{name}>"),
                    _ => text += &format!("\n<{name} "),
                }
            }
            let own = own_words(&text);
            let given = own.iter().any(|w| w.starts_with("paste"));
            assert!(!given || given_up, "{text}");
            excepted += usize::from(given);
            let before = own_words_before(&text);
            assert!(own.iter().all(|w| before.contains(w)), "{text}");
            if foreign {
                lost += usize::from(before.iter().any(|w| w.starts_with("paste")));
            } else {
                assert_eq!(own, before, "{text}");
            }
        }
        // The messages do what they are made for.
        assert!(lost > 500 && excepted > 0, "{lost} {excepted}");
    }

    /// The own words when each block ends at the last closing tag of its
    /// name, wherever that stands.
    fn own_words_before(text: &str) -> Vec<String> {
        let (mut own, mut pos) = (String::new(), 0);
        while let Some((start, name)) = next_block(text, pos) {
            own += &text[pos..start];
            own.push(' ');
            pos = block_at(text, start, name).end;
        }
        own += &text[pos..];
        own.split_whitespace().map(String::from).collect()
    }

    /// Item 4: lines of another session are not this session's; user lines
    /// without `origin` in a transcript that has it are counted and not
    /// quotable; the assistant's text before a message is kept as `asked`.
    #[test]
    fn foreign_lines_unmarked_lines_and_what_was_asked() {
        let mut other = typed("Wir verkaufen das Auto.", "2026-12-10T09:00:00Z");
        other = other.replacen("{", "{\"sessionId\":\"s-other\",", 1);
        let unmarked = json!({"type": "user", "timestamp": "2026-12-10T09:00:30Z",
            "message": {"role": "user", "content": "Wir verkaufen das Haus."}})
        .to_string();
        let lines = [
            reply(
                &format!("{} Sollen wir den Vertrag behalten?", "x".repeat(400)),
                "2026-12-10T08:59:00Z",
                None,
            ),
            other,
            unmarked,
            typed("ja", "2026-12-10T09:01:00Z"),
            typed("und noch etwas", "2026-12-10T09:02:00Z"),
        ];
        let text = lines.join("\n");
        let t = read_transcript(text.as_bytes(), u64::MAX, MAX_LINE_BYTES, Some("s-mine")).unwrap();
        assert_eq!(t.stats.foreign_session, 1);
        assert_eq!(t.stats.without_origin, 1);
        assert_eq!(t.messages.len(), 2);
        let asked = t.messages[0].asked.as_deref().unwrap();
        assert!(
            asked.ends_with("Sollen wir den Vertrag behalten?"),
            "{asked}"
        );
        assert!(asked.starts_with("...") && asked.chars().count() == MAX_ASKED_CHARS + 3);
        // Nothing came between the two typed messages: nothing was asked.
        assert!(t.messages[1].asked.is_none());
        assert!(!format!("{t:?}").contains("verkaufen"));
        // All assistant text since the last typed message counts, across a
        // tool call and its result; thinking and tool output never.
        let tool = json!({"type": "assistant", "timestamp": "2026-12-10T10:00:02Z", "message": {"role": "assistant", "content": [
            {"type": "thinking", "thinking": "SECRET"},
            {"type": "tool_use", "name": "Bash", "input": {"command": "ls"}}]}})
        .to_string();
        let result = json!({"type": "user", "timestamp": "2026-12-10T10:00:03Z", "message": {"role": "user", "content": [{"type": "tool_result", "content": "TOOL OUTPUT"}]}}).to_string();
        let lines = [
            typed("Was ist mit dem Stromvertrag?", "2026-12-10T10:00:00Z"),
            reply("Soll ich ihn k\u{fc}ndigen?", "2026-12-10T10:00:01Z", None),
            tool,
            result,
            reply("Erledigt.", "2026-12-10T10:00:04Z", None),
            typed("ja", "2026-12-10T10:01:00Z"),
        ];
        let t = read(&lines).unwrap();
        assert_eq!(
            t.messages[1].asked.as_deref(),
            Some("Soll ich ihn k\u{fc}ndigen?\nErledigt.")
        );
    }
}

#[cfg(test)]
mod stamp_tests {
    use super::tests::typed;
    use super::*;

    /// The stamp is the bytes read and their hash; a later read with the
    /// same prefix gives the same hash at that length.
    #[test]
    fn the_stamp_binds_to_a_prefix_hashed_while_reading() {
        let a = typed("eins", "2026-12-10T09:00:00Z") + "\n";
        let b = typed("zwei", "2026-12-10T09:01:00Z") + "\n";
        let t1 = read_transcript_at(a.as_bytes(), u64::MAX, MAX_LINE_BYTES, None, &[]).unwrap();
        assert_eq!(t1.read_bytes, a.len() as u64);
        let (n, h) = parse_stamp(&t1.stamp()).unwrap();
        assert_eq!(n, a.len() as u64);
        assert_eq!(h.len(), STAMP_HASH_HEX);
        let grown = format!("{a}{b}");
        let t2 =
            read_transcript_at(grown.as_bytes(), u64::MAX, MAX_LINE_BYTES, None, &[n]).unwrap();
        assert_eq!(t2.hash_at(n), Some(h.as_str()));
        // A message ends where its line ends, the line break left out.
        assert_eq!(t2.messages[0].end, n - 1);
        assert_eq!(t2.messages[1].end, grown.len() as u64 - 1);
        // Anywhere, also within a line: the hash of that many bytes.
        let t3 = read_transcript_at(
            grown.as_bytes(),
            u64::MAX,
            MAX_LINE_BYTES,
            None,
            &[n - 1, n],
        )
        .unwrap();
        let cut = read_transcript_at(
            &a.as_bytes()[..a.len() - 1],
            u64::MAX,
            MAX_LINE_BYTES,
            None,
            &[],
        )
        .unwrap();
        assert_eq!(cut.read_bytes, n - 1, "a whole last line without a break");
        assert_eq!(t3.hash_at(n - 1), Some(cut.read_hash.as_str()));
        assert_eq!(t3.hash_at(n), Some(h.as_str()), "two marks in one read");
        // Beyond the file: no hash.
        let t6 =
            read_transcript_at(a.as_bytes(), u64::MAX, MAX_LINE_BYTES, None, &[n + 5]).unwrap();
        assert!(t6.hash_at(n + 5).is_none());
        // An unfinished last line is left out; a whole one without a line
        // break is read.
        let half = format!("{a}{}", &b[..10]);
        let t4 = read_transcript_at(half.as_bytes(), u64::MAX, MAX_LINE_BYTES, None, &[]).unwrap();
        assert_eq!(t4.read_bytes, a.len() as u64);
        assert!(t4.stats.unfinished_tail);
        assert_eq!(t4.read_hash, t1.read_hash);
        let no_break = format!("{a}{}", b.trim_end());
        let t5 =
            read_transcript_at(no_break.as_bytes(), u64::MAX, MAX_LINE_BYTES, None, &[]).unwrap();
        assert_eq!(t5.messages.len(), 2);
        assert!(!t5.stats.unfinished_tail);
        assert_eq!(t5.read_bytes, no_break.len() as u64, "in the read length");
        // Its line break and a next line arrive: the stamp still holds and
        // the message lies within it.
        let later = format!("{no_break}\n{}", typed("drei", "2026-12-10T09:02:00Z"));
        let t7 = read_transcript_at(
            later.as_bytes(),
            u64::MAX,
            MAX_LINE_BYTES,
            None,
            &[t5.read_bytes],
        )
        .unwrap();
        assert_eq!(t7.hash_at(t5.read_bytes), Some(t5.read_hash.as_str()));
        assert_eq!(t7.messages[1].end, t5.read_bytes);
        assert_eq!(t7.messages.len(), 3);
        for bad in [
            "",
            "12",
            "12:xyz",
            "x:0123456789abcdef0123",
            "120-1765357200.0",
        ] {
            assert!(parse_stamp(bad).is_none(), "{bad}");
        }
    }
}
