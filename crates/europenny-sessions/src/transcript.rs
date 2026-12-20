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

use serde::{Deserialize, Serialize};

/// The longest line read; a longer one is skipped and counted.
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;
/// The most own characters kept of one typed message.
pub const MAX_MESSAGE_CHARS: usize = 100_000;
/// The version of the rules by which typed messages are cut into segments.
/// The tool's archive records it per stretch: a new version starts a new
/// stretch, so segments cut by an older rule are never mixed with newer ones.
pub const PARSER_VERSION: u32 = 1;
/// The most characters kept of an assistant reply.
pub const MAX_REPLY_CHARS: usize = 600;
/// The most files listed per turn.
pub const MAX_TURN_FILES: usize = 20;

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

/// A part of a typed message. Pasted and injected blocks keep only their
/// length, never their content: this is also how the tool's archive stores
/// them.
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypedMessage {
    /// 1 for the first typed message of the transcript.
    pub position: usize,
    /// RFC 3339, UTC, as the line gave it.
    pub time: Option<String>,
    pub segments: Vec<Segment>,
    /// True when the own text was longer than [`MAX_MESSAGE_CHARS`] and cut.
    pub cut: bool,
    /// The end of the assistant's text that came directly before this
    /// message (at most [`MAX_ASKED_CHARS`], `...` in front when cut): what
    /// a short answer answers. Taken from the transcript, never supplied.
    pub asked: Option<String>,
    /// The assistant's last text of this turn, at most [`MAX_REPLY_CHARS`].
    pub reply: Option<String>,
    /// The length of that last text before it was shortened.
    pub reply_chars: usize,
    /// Files the assistant wrote or edited in this turn.
    pub files: Vec<String>,
    /// The byte offset where the line of this message starts: where an
    /// incremental read of the archive starts again.
    #[serde(skip)]
    pub start: u64,
    /// The byte offset just after the line of this message: a note may
    /// quote it only when it lies within the part of the file it is bound to.
    #[serde(skip)]
    pub end: u64,
}

impl TypedMessage {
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
        if whole.chars().count() <= WHOLE_MESSAGE_CHARS {
            return QuoteCheck::QuoteWhole { message: whole };
        }
        if q.chars().count() < SHORT_QUOTE_CHARS {
            return QuoteCheck::TooShort;
        }
        // Every own segment, split into sentences, in message order: the
        // sentence before or after a quote may sit in a neighbouring one.
        let last = self.segments.len().saturating_sub(1);
        let mut all: Vec<Sentences> = Vec::new();
        let mut prev_end = true;
        for (i, s) in self.segments.iter().enumerate() {
            if let Segment::Own(t) = s {
                let b = Sentences::of(t, i == 0, i == last, prev_end);
                prev_end = b.end_ok;
                all.push(b);
            }
        }
        let mut around: Option<String> = None;
        for (k, b) in all.iter().enumerate() {
            for (s, _) in b.text.match_indices(q.as_str()) {
                let e = s + q.len();
                match b.whole_sentences(s, e) {
                    Some((first, lastp)) => {
                        let before = if first > 0 {
                            b.piece(first - 1)
                        } else {
                            all[..k]
                                .iter()
                                .rev()
                                .find_map(|x| x.pieces.len().checked_sub(1).map(|n| x.piece(n)))
                                .unwrap_or_default()
                        };
                        let after = if lastp + 1 < b.pieces.len() {
                            b.piece(lastp + 1)
                        } else {
                            all[k + 1..]
                                .iter()
                                .find_map(|x| (!x.pieces.is_empty()).then(|| x.piece(0)))
                                .unwrap_or_default()
                        };
                        return QuoteCheck::Sentences {
                            before: tail_chars(&before, CONTEXT_CHARS),
                            after: head_chars(&after, CONTEXT_CHARS),
                        };
                    }
                    None => {
                        if around.is_none() {
                            around = Some(b.enclosing(s, e));
                        }
                    }
                }
            }
        }
        QuoteCheck::NotWholeSentences {
            enclosing: around.unwrap_or_default(),
        }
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
    /// directly before and after it in the message (empty when none).
    Sentences { before: String, after: String },
    /// Not in the person's own words of the message.
    NotFound,
    /// The quote ends with a question mark: a question is not a decision.
    Question,
    /// Found, but the message is short and must be quoted whole: the
    /// message's own words.
    QuoteWhole { message: String },
    /// Found, but shorter than [`SHORT_QUOTE_CHARS`] in a longer message.
    TooShort,
    /// Found, but not whole sentences: the sentences around it.
    NotWholeSentences { enclosing: String },
}

/// True when `q` ends with a question mark (closing quotes or brackets and
/// symbol-only tokens aside).
fn is_question(q: &str) -> bool {
    strip_symbol_tokens(q)
        .trim_end_matches(CLOSERS)
        .ends_with(['?', '\u{ff1f}'])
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

/// Whether a space between `prev` and `next` that stood for `newlines` line
/// breaks ends a sentence. The rule: a blank line always does; a line
/// break before a list marker does; otherwise only an end mark (see
/// [`ends_with_mark`]) followed by a token with a letter or digit whose
/// first letter is not lowercase. A pure decision on the text.
pub fn boundary(prev: &str, next: &str, newlines: usize) -> bool {
    if newlines >= 2 || (newlines == 1 && list_marker(next) > 0) {
        return true;
    }
    let token = next.split(' ').next().unwrap_or("");
    !symbol_only(token) && ends_with_mark(prev) && may_start(next)
}

/// The sentences of a text, whitespace collapsed, by the rule of
/// [`boundary`]. A pure function.
pub fn sentences(text: &str) -> Vec<String> {
    let b = Sentences::of(text, true, true, true);
    (0..b.pieces.len()).map(|k| b.piece(k)).collect()
}

impl Sentences {
    /// `raw` is one own segment; `msg_start` and `msg_end` say whether it
    /// begins or ends the message, `after_end` whether the own words before
    /// it (across a block) ended a sentence.
    fn of(raw: &str, msg_start: bool, msg_end: bool, after_end: bool) -> Sentences {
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
            if boundary(&text[..i], &text[i + 1..], n) {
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
            || (after_end && may_start(&text));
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
    /// Bytes read.
    pub bytes: u64,
    /// The file ended in a line the client is still writing; it was left
    /// out.
    pub unfinished_tail: bool,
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
            buffer_peak: self.buffer_peak.max(base.buffer_peak),
            bytes: f(base.bytes, self.bytes, before.bytes),
            unfinished_tail: self.unfinished_tail,
        }
    }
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
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub version: Option<String>,
    /// The earliest and latest time of a user or assistant line.
    pub first_time: Option<String>,
    pub last_time: Option<String>,
    pub stats: ReadStats,
}

impl Transcript {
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

/// A cheap look at a line: can it be a `user` or `assistant` line? Lines
/// without either marker are bookkeeping and never parsed.
fn may_matter(line: &[u8]) -> bool {
    [
        &b"\"type\":\"user\""[..],
        b"\"type\": \"user\"",
        b"\"type\":\"assistant\"",
        b"\"type\": \"assistant\"",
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

#[derive(Debug, Deserialize)]
struct RawInput {
    file_path: Option<String>,
    notebook_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawBlock {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    name: Option<String>,
    input: Option<RawInput>,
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
    cut: bool,
    /// The assistant's text since the candidate before (bounded).
    asked: String,
    reply: Option<String>,
    reply_chars: usize,
    files: Vec<String>,
    /// The byte offset where its line starts.
    start: u64,
    /// The byte offset just after its line.
    end: u64,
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
/// digits, `-`, `_`, `.` and `:`.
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
        && (after.starts_with(['>', '/']) || after.starts_with(char::is_whitespace)))
    .then_some(name)
}

/// True when `s[..i]` ends at the start of a line: nothing but spaces and
/// tabs since the last line break or the start of the text.
fn at_line_start(s: &str, i: usize) -> bool {
    s[..i]
        .rsplit('\n')
        .next()
        .is_some_and(|l| l.chars().all(|c| c == ' ' || c == '\t'))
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

/// Split a typed text into own words and blocks that are not the person's:
/// every XML-like tagged block, `<name ...>` to `</name>`. A block ends at
/// the last closing tag of its name in the text (a paste may hold its own
/// closing tag); a block without its closing tag runs to the end of the
/// text. When in doubt, the words are not the person's own.
pub fn segments_of(text: &str) -> Vec<Segment> {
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
        let after_open = start + 1 + name.len();
        let close = format!("</{name}>");
        let tag_end = text[after_open..].find('>').map(|i| after_open + i);
        let (inner_len, end) = match tag_end {
            // Self-closing: `<name ... />`.
            Some(te) if text[..te].ends_with('/') => (0, te + 1),
            Some(te) => match text[te + 1..].rfind(&close) {
                Some(ci) => (
                    text[te + 1..te + 1 + ci].chars().count(),
                    te + 1 + ci + close.len(),
                ),
                None => (text[te + 1..].chars().count(), text.len()),
            },
            None => (text[after_open..].chars().count(), text.len()),
        };
        out.push(if name == "pasted_content" {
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

/// The first `max` characters of `s`, with `...` after when cut.
fn head_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}...", s.chars().take(max).collect::<String>())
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

#[derive(Debug, Default)]
struct Builder {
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
    /// as a candidate, joined, its last [`MAX_ASKED_CHARS`] + 1 characters.
    pending_text: String,
}

impl Builder {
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
        if !may_matter(bytes) {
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
                self.stats.unparsable += 1;
                return;
            }
        };
        self.any_parsed = true;
        let foreign = matches!(
            (&self.expected, &raw.session_id),
            (Some(want), Some(got)) if want != got
        );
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
            Some("user") => self.user(raw),
            Some("assistant") => self.assistant(raw),
            _ => self.stats.skipped += 1,
        }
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
        let mut tool_result = false;
        let mut raw_text = String::new();
        match raw.message.and_then(|m| m.content) {
            Some(RawContent::Text(t)) => {
                raw_text.push_str(&t);
                texts.extend(segments_of(&t));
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
                            texts.extend(segments_of(&t));
                        }
                        Some("image") => texts.push(Segment::Image),
                        Some("tool_result") => tool_result = true,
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
        // Keep the own words up to the bound; an own segment is cut, never
        // a block marker.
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
        // Drop separators that ended up at the edges.
        while matches!(segments.first(), Some(Segment::Own(t)) if t.trim().is_empty()) {
            segments.remove(0);
        }
        while matches!(segments.last(), Some(Segment::Own(t)) if t.trim().is_empty()) {
            segments.pop();
        }
        // Neighbouring own parts (text blocks of one message) are one part.
        let mut merged: Vec<Segment> = Vec::new();
        for s in segments {
            match (merged.last_mut(), s) {
                (Some(Segment::Own(a)), Segment::Own(b)) => a.push_str(&b),
                (_, s) => merged.push(s),
            }
        }
        let asked = std::mem::take(&mut self.pending_text);
        self.candidates.push(Candidate {
            by_origin,
            by_shape,
            time,
            segments: merged,
            cut,
            asked,
            reply: None,
            reply_chars: 0,
            files: Vec::new(),
            start: self.line_start,
            end: self.at,
        });
    }

    fn assistant(&mut self, raw: RawLine) {
        self.stats.assistant_lines += 1;
        self.common(&raw);
        if raw.is_sidechain == Some(true) {
            return;
        }
        let Some(RawContent::Blocks(blocks)) = raw.message.and_then(|m| m.content) else {
            return;
        };
        for b in &blocks {
            if b.kind.as_deref() == Some("text") {
                let t = b.text.as_deref().unwrap_or_default();
                if !t.trim().is_empty() {
                    if !self.pending_text.is_empty() {
                        self.pending_text.push('\n');
                    }
                    self.pending_text.push_str(t.trim());
                    keep_tail(&mut self.pending_text, MAX_ASKED_CHARS + 1);
                }
            }
        }
        let Some(c) = self.candidates.last_mut() else {
            return;
        };
        {
            for b in blocks {
                match b.kind.as_deref() {
                    Some("text") => {
                        let t = b.text.unwrap_or_default();
                        if !t.trim().is_empty() {
                            let (s, n) = cut_chars(t.trim(), MAX_REPLY_CHARS);
                            c.reply = Some(s);
                            c.reply_chars = n;
                        }
                    }
                    Some("tool_use") => {
                        let writes = matches!(
                            b.name.as_deref(),
                            Some("Write" | "Edit" | "MultiEdit" | "NotebookEdit")
                        );
                        let path = b.input.and_then(|i| i.file_path.or(i.notebook_path));
                        if let (true, Some(p)) = (writes, path) {
                            let p = europenny_facts::one_line(&p);
                            if !c.files.contains(&p) && c.files.len() < MAX_TURN_FILES {
                                c.files.push(p);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn finish(self) -> Result<Transcript, TranscriptError> {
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
        }
        if !self.any_parsed {
            return Err(TranscriptError::Unreadable(if self.stats.lines == 0 {
                "the file is empty".into()
            } else {
                format!(
                    "none of its {} lines is a JSON object of a known shape",
                    self.stats.lines
                )
            }));
        }
        if !self.any_user {
            let types: Vec<String> = self
                .unknown_types
                .iter()
                .take(8)
                .map(|(k, n)| format!("{k} {n}"))
                .collect();
            return Err(TranscriptError::Unreadable(format!(
                "no `user` line in {} lines (types seen: {}); the format may have changed",
                self.stats.lines,
                if types.is_empty() {
                    "none".into()
                } else {
                    types.join(", ")
                }
            )));
        }
        let format = match &self.resume {
            Some(r) => r.format,
            None if self.any_origin => TranscriptFormat::Origin,
            None => TranscriptFormat::NoTypedMarker,
        };
        let base = self.resume.as_ref().map_or(0, |r| r.position_before);
        let mut first_asked = self.resume.as_ref().map(|r| r.asked.clone());
        // Keep the messages typed under the format's rule; what followed a
        // dropped candidate belongs to the turn before it.
        let mut messages: Vec<TypedMessage> = Vec::new();
        let mut stats = self.stats;
        // What a kept message answers: all assistant text since the kept
        // message before it, a dropped user line in between notwithstanding.
        let mut since = String::new();
        for c in self.candidates {
            let typed = match format {
                TranscriptFormat::Origin => c.by_origin,
                TranscriptFormat::NoTypedMarker => c.by_shape,
            };
            if format == TranscriptFormat::Origin && c.by_shape && !c.by_origin {
                stats.without_origin += 1;
            }
            if !c.asked.is_empty() {
                if !since.is_empty() {
                    since.push('\n');
                }
                since.push_str(&c.asked);
                keep_tail(&mut since, MAX_ASKED_CHARS + 1);
            }
            if typed {
                let asked = std::mem::take(&mut since);
                // The message a resumed read starts at keeps what it
                // answered as archived: the text before it was not read.
                let asked = match first_asked.take() {
                    Some(a) => a,
                    None => (!asked.is_empty()).then(|| tail_chars(&asked, MAX_ASKED_CHARS)),
                };
                messages.push(TypedMessage {
                    position: base + messages.len() + 1,
                    time: c.time,
                    segments: c.segments,
                    cut: c.cut,
                    asked,
                    reply: c.reply,
                    reply_chars: c.reply_chars,
                    files: c.files,
                    start: c.start,
                    end: c.end,
                });
            } else if let Some(prev) = messages.last_mut() {
                if c.reply.is_some() {
                    prev.reply = c.reply;
                    prev.reply_chars = c.reply_chars;
                }
                for f in c.files {
                    if !prev.files.contains(&f) && prev.files.len() < MAX_TURN_FILES {
                        prev.files.push(f);
                    }
                }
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
    read_inner(reader, limit, max_line, session, marks, None)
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
    /// Where the archived part ends: the reader's counts are also taken
    /// as they stand at the first line from there on
    /// ([`Transcript::stats_before`]), so that the archive adds only the
    /// counts of lines it has not seen.
    pub counts_from: u64,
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
    read_inner(reader, limit, max_line, session, marks, Some(resume))
}

fn read_inner<R: std::io::Read>(
    reader: R,
    limit: u64,
    max_line: usize,
    session: Option<&str>,
    marks: &[u64],
    resume: Option<&Resume>,
) -> Result<Transcript, TranscriptError> {
    let mut r = Hashing::new(
        BufReader::with_capacity(64 * 1024, reader.take(limit)),
        marks,
    );
    let mut buf: Vec<u8> = Vec::new();
    let mut b = Builder {
        expected: session.map(str::to_string),
        resume: resume.cloned(),
        ..Builder::default()
    };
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
    read_transcript_at(
        std::fs::File::open(path)?,
        limit,
        MAX_LINE_BYTES,
        session,
        marks,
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
    read_transcript_resumed(
        std::fs::File::open(path)?,
        limit,
        MAX_LINE_BYTES,
        session,
        marks,
        resume,
    )
}

/// What a short look at a transcript found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// A `user` line was found.
    Readable,
    /// The whole file was read and it is not a transcript: the reason.
    Unreadable(String),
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
    let Ok(f) = std::fs::File::open(path) else {
        return Probe::Unreadable("it cannot be opened".into());
    };
    let mut r = BufReader::with_capacity(64 * 1024, f.take(budget));
    let mut buf = Vec::new();
    let mut b = Builder::default();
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
                if b.any_user {
                    return Probe::Readable;
                }
            }
        }
    }
    if read < meta.len().min(budget) || meta.len() > budget {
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
            cut: false,
            asked: None,
            reply: None,
            reply_chars: 0,
            files: vec![],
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
            cut: false,
            asked: None,
            reply: None,
            reply_chars: 0,
            files: vec![],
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
                after: "Das bleibt so!".into()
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
                after: "2) Zweitens nichts".into()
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
            "{filler}Die Rate ist 635.10 Euro im Monat ab jetzt."
        ));
        assert!(matches!(
            n.check_quote("10 Euro im Monat ab jetzt."),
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
        // Uppercase is needed after the mark; a symbol token belongs before.
        assert_eq!(sentences("Gut. und weiter."), ["Gut. und weiter."]);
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
        assert_eq!(head_chars("abc", 2), "ab...");
        assert_eq!(tail_chars("abc", CONTEXT_CHARS), "abc");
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
        // Inline, an unknown tag is text; a known one is a block anywhere.
        assert_eq!(
            segments_of("Nimm <b>das</b> hier."),
            vec![Segment::Own("Nimm <b>das</b> hier.".into())]
        );
        assert_eq!(segments_of("  <x-y:z a=1/>"), vec![Segment::Injected(0)]);
        assert_eq!(open_tag_at("<3", 0), None);
        assert_eq!(open_tag_at("<a.b c", 0), Some("a.b"));
        assert!(at_line_start("x\n  <", 4));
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
