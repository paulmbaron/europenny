//! The decision records: `_europenny/decisions.md`.
//!
//! One block per record: a `## <id>` heading, then one `- key: value` line
//! per field, each value a JSON value (strings quoted), in a fixed order.
//! Readable as markdown, parsed strictly: a line the format does not know
//! stops the write, so a hand edit is never overwritten silently.
//!
//! A record is identified by (session, position, topic) and is never
//! removed: a later note leaves it alone, the person can reject it. Of the
//! versions of one record (a message the client rewrote) the latest one
//! that is not rejected and not waiting for the person stands for it.
//! Records of one area are one decision when they share a topic or one
//! names the other in `replaces`; of those that stand, the one stated latest
//! (the time of its own typed message, then position, then session id) is
//! `current`, the others are `superseded`. The states are worked out again
//! on every write, so the order in which sessions are read does not matter.

use std::cmp::{Ordering, Reverse};
use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// The file, relative to the data folder.
pub const DECISIONS_FILE: &str = "_europenny/decisions.md";
pub(crate) const DECISIONS_NAME: &str = "decisions.md";

/// What was stated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Decision,
    Fact,
    Answer,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        match s.trim() {
            "decision" => Some(Kind::Decision),
            "fact" => Some(Kind::Fact),
            "answer" => Some(Kind::Answer),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Decision => "decision",
            Kind::Fact => "fact",
            Kind::Answer => "answer",
        }
    }
}

/// Where a record stands; worked out from all records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordState {
    Current,
    Superseded,
    /// Waiting for the person's yes or no.
    Proposed,
    /// The person said no.
    Rejected,
}

impl RecordState {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordState::Current => "current",
            RecordState::Superseded => "superseded",
            RecordState::Proposed => "proposed",
            RecordState::Rejected => "rejected",
        }
    }
}

/// One record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(skip)]
    pub id: String,
    pub area: String,
    pub topic: String,
    pub kind: Kind,
    pub state: RecordState,
    /// The reading session's summary in its own words, third person. Not
    /// the person's words: the quote is what counts.
    pub text: String,
    /// The person's exact words: whole sentences or the whole message.
    pub quote: String,
    /// The sentence directly before the quote in the same typed message,
    /// taken by the tool (at most 200 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The sentence directly after the quote in the same typed message; when
    /// questions follow it, all of them (at most 200 characters: of more the
    /// beginning and the end, or the first short question when it stands in
    /// neither).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// The end of the assistant's text right before the message, taken
    /// from the transcript: what a short answer answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// The first 20 hex digits of SHA-256 over all of the person's own words
    /// in the message, whitespace collapsed ([`words_digest`]): how a later
    /// read tells that the message changed around the quote. Absent on
    /// records written before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    /// The chat's boundary `asked`, `before` and `after` were taken under:
    /// nothing in them is from before it. Absent for a chat read whole, and
    /// on records written before it was kept (`proof.rs` decides those).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_since: Option<String>,
    /// When the person had context from before the boundary removed from the
    /// record ([`crate::old_context`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_removed: Option<String>,
    pub session: String,
    /// Other sessions that hold the same statement (same quote, same message
    /// time): a forked or copied transcript. One statement, one record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_in: Vec<String>,
    /// The typed message the quote comes from.
    pub position: usize,
    /// The time of that typed message (RFC 3339, UTC): what orders
    /// records. `None` when the line had none; such a record is proposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stated: Option<String>,
    /// When it was recorded.
    pub recorded: String,
    /// The transcript format it was read from.
    pub format: String,
    /// The profile of the run that wrote it: `full` or `unattended`.
    pub by: String,
    /// Why it waits for the person's word before it counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_reason: Option<String>,
    /// When the person said yes to it (decision_confirm only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<String>,
    /// When the person said no to it (decision_confirm only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected: Option<String>,
    /// The latest note of its session no longer contains it. It stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_in_latest_note: bool,
    /// Since when nothing holds the typed message it comes from any more: a
    /// re-read of its chat found it neither in the transcript nor in the
    /// tool's archive. The person's yes ends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_gone: Option<String>,
    /// Since when it is not known whether anything still holds that message:
    /// a re-read did not find it, and not everything that may hold it could
    /// be read. Ended when a re-read finds the message or finds it gone, and
    /// by the person's yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_unchecked: Option<String>,
    /// `archive`: noted from the tool's archive, the transcript gone or
    /// unreadable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// The earlier version of this record: the same session, message and
    /// topic with other words (a message the client rewrote, or another
    /// sentence of it). It supersedes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// The record of the same area this one replaces whatever its topic, as
    /// the note named it: the two are one decision, and the one stated later
    /// is current.
    /// Records written before `previous` existed hold an earlier version here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// That context of it is not shown, or was removed. Set for a view, like
    /// `review`.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub withheld: Option<String>,
    /// What to ask the person before relying on it. Set for a view
    /// ([`crate::records_for_view`]) and never written: not in [`ORDER`].
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

/// The fields in the order they are written.
const ORDER: [&str; 33] = [
    "area",
    "topic",
    "kind",
    "state",
    "text",
    "quote",
    "before",
    "after",
    "asked",
    "words",
    "context_since",
    "context_removed",
    "session",
    "also_in",
    "position",
    "stated",
    "recorded",
    "format",
    "by",
    "proposal_reason",
    "confirmed",
    "rejected",
    "not_in_latest_note",
    "message_gone",
    "message_unchecked",
    "from",
    "subject",
    "key",
    "value",
    "unit",
    "previous",
    "replaces",
    "superseded_by",
];

/// The `key` of a record that settles deadlines; its `value` holds one
/// [`europenny_facts::DeadlineRef::stored`] per line. No field of its own: a program
/// that does not know it reads the file as before.
pub(crate) const SETTLES: &str = "settles";

/// The id of a record: `d-` and ten hex digits over session, position and
/// topic, so the same statement read again keeps its id.
pub fn record_id(session: &str, position: usize, topic: &str) -> String {
    let h = europenny_facts::sha256_hex(format!("{session}\n{position}\n{topic}").as_bytes());
    format!("d-{}", h.get(..10).unwrap_or(&h))
}

/// The id of a later version of a record: the same session, position and
/// topic with other words (a message the client rewrote), after the version
/// `previous`; `context` is what stands around the quote
/// ([`Record::context`]), so the same quote with other words around it is
/// another version. The same words after the same version keep their id;
/// words that come back after another version get a new one.
pub fn version_id(
    session: &str,
    position: usize,
    topic: &str,
    quote: &str,
    context: &str,
    previous: &str,
) -> String {
    let q = crate::transcript::collapse(quote);
    let h = europenny_facts::sha256_hex(
        format!("{session}\n{position}\n{topic}\n{q}\n{context}\n{previous}").as_bytes(),
    );
    format!("d-{}", h.get(..10).unwrap_or(&h))
}

/// The digest of a message's own words kept on a record ([`Record::words`]);
/// `own` is the text with whitespace collapsed.
pub fn words_digest(own: &str) -> String {
    let h = europenny_facts::sha256_hex(crate::transcript::collapse(own).as_bytes());
    h.get(..20).unwrap_or(&h).to_string()
}

/// A quote shorter than this is shown with what the assistant asked, and
/// what it asked is part of what the quote states.
pub(crate) const SHOW_ASKED_BELOW: usize = 60;

impl Record {
    /// What stands around the quote as stored, one per line: the sentence
    /// before and after, the digest of the message, and for a short quote
    /// what it answers.
    pub fn context(&self) -> String {
        let c = |x: &Option<String>| crate::transcript::collapse(x.as_deref().unwrap_or(""));
        let asked = if self.quote_is_short() {
            c(&self.asked)
        } else {
            String::new()
        };
        [c(&self.before), c(&self.after), c(&self.words), asked].join("\n")
    }

    /// The deadlines the person's words settle; empty for any other record.
    pub fn settles(&self) -> Vec<europenny_facts::DeadlineRef> {
        if self.key.as_deref() != Some(SETTLES) || self.subject.is_some() {
            return Vec::new();
        }
        let lines = self.value.as_deref().unwrap_or_default().lines();
        lines
            .filter_map(europenny_facts::DeadlineRef::parse)
            .collect()
    }

    /// True when the quote is short enough that what it answers counts.
    pub(crate) fn quote_is_short(&self) -> bool {
        self.quote.chars().count() < SHOW_ASKED_BELOW
    }

    /// True when `other`, with the same quote, comes from a message whose own
    /// words differ: by the digests, or when one has none by the sentences
    /// stored around the quote. Whitespace does not count.
    pub fn words_differ(&self, other: &Record) -> bool {
        let c = |x: &Option<String>| crate::transcript::collapse(x.as_deref().unwrap_or(""));
        // Sentences cut by other rules, or shortened, are parts of each
        // other.
        let same = |a: &str, b: &str, part: fn(&str, &str) -> bool| {
            a.is_empty() == b.is_empty() && (part(a, b) || part(b, a))
        };
        match (&self.words, &other.words) {
            (Some(a), Some(b)) => a != b,
            _ => {
                let front = |x: &Option<String>| c(x).trim_start_matches("...").to_string();
                let back = |x: &Option<String>| c(x).trim_end_matches("...").to_string();
                !same(&front(&self.before), &front(&other.before), |a, b| {
                    a.ends_with(b)
                }) || !same(&back(&self.after), &back(&other.after), |a, b| {
                    a.starts_with(b)
                })
            }
        }
    }

    /// True when the record comes from a message whose own words are `own`
    /// as far as it tells: by the digest; without one, when the sentences
    /// stored before and after the quote still stand directly around it, or
    /// nothing does where none is stored. How the sentences were cut or
    /// shortened does not matter, nor a symbol or a list marker between them.
    pub fn stands_in(&self, own: &str) -> bool {
        if let Some(w) = &self.words {
            return *w == words_digest(own);
        }
        let between = |t: &str| {
            !t.chars().any(char::is_alphanumeric)
                || t.strip_suffix(['.', ')'])
                    .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
        };
        let split = |x: &str| -> Vec<String> { x.split_whitespace().map(Into::into).collect() };
        let own = split(own);
        let quote = split(&self.quote);
        let before = self.before.as_deref().unwrap_or("").trim();
        let before = split(before.strip_prefix("...").unwrap_or(before));
        let after = self.after.as_deref().unwrap_or("").trim();
        let after = split(after.strip_suffix("...").unwrap_or(after));
        // `next` gives the words from the quote outwards; `fits` compares
        // the outermost one, which may be cut.
        let side = |next: Vec<&String>, want: Vec<&String>, fits: fn(&str, &str) -> bool| {
            let skips = next.iter().take_while(|t| between(t)).count();
            if want.is_empty() {
                return skips == next.len();
            }
            (0..=skips).any(|k| {
                let have = &next[k..];
                let last = want.len() - 1;
                have.len() > last
                    && have[..last] == want[..last]
                    && fits(have[last].as_str(), want[last].as_str())
            })
        };
        !quote.is_empty()
            && (0..own.len()).any(|i| {
                own[i..].starts_with(&quote)
                    && side(
                        own[..i].iter().rev().collect(),
                        before.iter().rev().collect(),
                        |a, b| a.ends_with(b),
                    )
                    && side(
                        own[i + quote.len()..].iter().collect(),
                        after.iter().collect(),
                        |a, b| a.starts_with(b),
                    )
            })
    }

    /// True when `other` is of the same session, message and topic: another
    /// version of the same record.
    pub(crate) fn same_source(&self, other: &Record) -> bool {
        self.session == other.session
            && self.position == other.position
            && self.topic == other.topic
    }

    /// True when `other` states the same as this record: the same quote,
    /// whitespace collapsed, from a message with the same time.
    pub fn same_statement(&self, other: &Record) -> bool {
        self.stated.is_some()
            && self.stated == other.stated
            && crate::transcript::collapse(&self.quote) == crate::transcript::collapse(&other.quote)
    }

    /// True when this rejected record keeps `new` out: the same session
    /// and message whatever the topic, or the same statement from any
    /// session.
    pub fn blocks(&self, new: &Record) -> bool {
        self.rejected.is_some()
            && ((self.session == new.session && self.position == new.position)
                || self.same_statement(new))
    }

    /// True when it competes: not rejected, and not waiting for the
    /// person's yes.
    pub fn counts(&self) -> bool {
        self.rejected.is_none() && (self.proposal_reason.is_none() || self.confirmed.is_some())
    }

    /// The time it is ordered by: its message's time, else (a confirmed
    /// record without one) the time of the person's yes.
    pub fn when(&self) -> &str {
        self.stated
            .as_deref()
            .or(self.confirmed.as_deref())
            .unwrap_or("")
    }
}

/// The order of statements: stated, then position, then session; at a tie,
/// a record that names the other in `previous` or `replaces` is the later
/// one.
pub(crate) fn later(a: &Record, b: &Record) -> Ordering {
    let names = |x: &Record, y: &Record| {
        x.previous.as_deref() == Some(y.id.as_str()) || x.replaces.as_deref() == Some(y.id.as_str())
    };
    (a.when(), a.position, a.session.as_str())
        .cmp(&(b.when(), b.position, b.session.as_str()))
        .then_with(|| {
            if names(a, b) {
                Ordering::Greater
            } else if names(b, a) {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
}

/// The record `r` is a later version of: the one it names in `previous`,
/// or, written before that field existed, the earlier version it holds in
/// `replaces` (the same session, message and topic). `get` finds a record
/// by its id.
pub(crate) fn earlier_version<'a>(
    r: &'a Record,
    get: impl Fn(&str) -> Option<&'a Record>,
) -> Option<&'a Record> {
    let found = |id: Option<&str>| id.and_then(&get).filter(|o| o.id != r.id);
    found(r.previous.as_deref())
        .or_else(|| found(r.replaces.as_deref()).filter(|o| r.same_source(o)))
}

/// Groups of record indices, joined pair by pair.
struct Groups(Vec<usize>);

impl Groups {
    fn new(n: usize) -> Groups {
        Groups((0..n).collect())
    }

    fn of(&self, mut i: usize) -> usize {
        while self.0[i] != i {
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.of(a), self.of(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// The records by source: the versions of one record, and which of them
/// stands for it.
struct Sources {
    index: BTreeMap<String, usize>,
    groups: Groups,
    /// How many versions come before each record.
    depth: Vec<usize>,
    /// Per source with a record that counts: the latest such version.
    stands: BTreeMap<usize, usize>,
    /// Per area and topic: one of the records that stand there.
    topics: BTreeMap<(String, String), usize>,
    /// The next version that counts, for an earlier one that counts.
    next: Vec<Option<usize>>,
}

/// The order of statements of one record: time, position, session.
fn stated_order(r: &Record) -> (&str, usize, &str) {
    (r.when(), r.position, r.session.as_str())
}

impl Sources {
    fn of(records: &[Record]) -> Sources {
        let n = records.len();
        let index: BTreeMap<String, usize> = records
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.clone(), i))
            .collect();
        let at = |id: &str| index.get(id).copied();
        // The versions of one source, by their links alone.
        let previous: Vec<Option<usize>> = records
            .iter()
            .map(|r| earlier_version(r, |id| at(id).map(|i| &records[i])).and_then(|o| at(&o.id)))
            .collect();
        let mut groups = Groups::new(n);
        let mut depth = vec![0; n];
        for i in 0..n {
            let mut p = previous[i];
            if let Some(p) = p {
                groups.join(i, p);
            }
            // Bounded: links made by hand may run in a circle.
            while let Some(x) = p
                && depth[i] < n
            {
                depth[i] += 1;
                p = previous[x];
            }
        }
        // The latest version that counts stands for its source; an earlier
        // one is superseded by the next that counts.
        let mut next = vec![None; n];
        let mut versions: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in (0..n).filter(|i| records[*i].counts()) {
            versions.entry(groups.of(i)).or_default().push(i);
        }
        let mut stands = BTreeMap::new();
        let mut topics = BTreeMap::new();
        for (s, mut l) in versions {
            l.sort_by_key(|i| {
                (
                    depth[*i],
                    stated_order(&records[*i]),
                    records[*i].id.as_str(),
                )
            });
            for w in l.windows(2) {
                next[w[0]] = Some(w[1]);
            }
            if let Some(last) = l.last() {
                stands.insert(s, *last);
                let r = &records[*last];
                topics
                    .entry((r.area.clone(), r.topic.clone()))
                    .or_insert(*last);
            }
        }
        Sources {
            index,
            groups,
            depth,
            stands,
            topics,
            next,
        }
    }

    fn standing(&self, i: usize) -> Option<usize> {
        self.stands.get(&self.groups.of(i)).copied()
    }

    /// The record that stands for what the name `id` leads to in `area`: the
    /// named record's source; when none of its versions counts, what it
    /// replaced itself, and so on; when that ends nowhere, the topic of the
    /// last one of them that has a record that counts. When nothing there
    /// counts: `Err` with the dead end, one record for the last source
    /// reached. Bounded: names may run in a circle.
    fn reach(&self, records: &[Record], area: &str, id: &str) -> Result<usize, Option<usize>> {
        let mut path: Vec<usize> = Vec::new();
        let mut at = self.index.get(id).copied();
        while let Some(x) = at
            && records[x].area == area
            && !path.contains(&x)
        {
            if let Some(b) = self.standing(x) {
                return if records[b].area == area {
                    Ok(b)
                } else {
                    Err(None)
                };
            }
            path.push(x);
            at = records[x]
                .replaces
                .as_deref()
                .and_then(|y| self.index.get(y).copied());
        }
        let topic = path.iter().rev().find_map(|x| {
            self.topics
                .get(&(area.to_string(), records[*x].topic.clone()))
                .copied()
        });
        // The same one whichever version was named, and wherever a circle
        // was entered.
        let circle = at.and_then(|x| path.iter().position(|p| *p == x));
        let end: Vec<usize> = path[circle.unwrap_or(path.len().saturating_sub(1))..]
            .iter()
            .map(|x| self.groups.of(*x))
            .collect();
        topic.ok_or_else(|| {
            (0..records.len())
                .find(|i| records[*i].area == area && end.contains(&self.groups.of(*i)))
        })
    }
}

/// A name that joins two sources into one decision.
struct Link {
    /// The record that names, and the record that stands for its source.
    by: usize,
    from: usize,
    /// The record that stands for what the name leads to, or its dead end.
    to: usize,
}

/// The names of records that count that lead to another source of their
/// area.
fn links(records: &[Record], s: &Sources) -> Vec<Link> {
    records
        .iter()
        .enumerate()
        .filter(|(_, r)| r.counts())
        .filter_map(|(by, r)| {
            let from = s.standing(by).filter(|a| records[*a].area == r.area)?;
            // Names of one dead end are one decision too.
            let to = s
                .reach(records, &r.area, r.replaces.as_deref()?)
                .or_else(|end| end.ok_or(()))
                .ok()?;
            (from != to).then_some(Link { by, from, to })
        })
        .collect()
}

/// What [`settle`] works out for each record, in the records' order: how
/// many versions come before it, and for one that counts and is not
/// current the id of the record that supersedes it.
struct Settled {
    depth: Vec<usize>,
    superseded_by: Vec<Option<String>>,
}

fn decide(records: &[Record]) -> Settled {
    let sources = Sources::of(records);
    let stands = &sources.stands;
    let order = |i: usize| stated_order(&records[i]);
    let mut superseded_by: Vec<Option<String>> = sources
        .next
        .iter()
        .map(|x| x.map(|i| records[i].id.clone()))
        .collect();
    // Sources of one area linked by topic or by name are one decision.
    let mut decision = Groups::new(records.len());
    for i in stands.values().copied() {
        let r = &records[i];
        if let Some(first) = sources.topics.get(&(r.area.clone(), r.topic.clone())) {
            decision.join(*first, i);
        }
    }
    let names: Vec<(usize, usize)> = links(records, &sources)
        .into_iter()
        .map(|l| (l.from, l.to))
        .collect();
    for (a, b) in &names {
        decision.join(*a, *b);
    }
    // Of each decision the latest stated is current. At a tie, one that
    // another of the tied names is the earlier; then the order recorded.
    let mut decisions: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in stands.values().copied() {
        decisions.entry(decision.of(i)).or_default().push(i);
    }
    for l in decisions.values() {
        let last = l.iter().map(|i| order(*i)).max();
        let tied: Vec<usize> = l
            .iter()
            .copied()
            .filter(|i| Some(order(*i)) == last)
            .collect();
        let named = |i: &usize| names.iter().any(|(a, b)| b == i && tied.contains(a));
        let by_record = |i: &usize| (records[*i].recorded.as_str(), records[*i].id.as_str());
        let current = tied
            .iter()
            .copied()
            .filter(|i| !named(i))
            .max_by_key(by_record)
            .or_else(|| tied.iter().copied().max_by_key(by_record));
        if let Some(c) = current {
            for i in l.iter().copied().filter(|i| *i != c) {
                superseded_by[i] = Some(records[c].id.clone());
            }
        }
    }
    Settled {
        depth: sources.depth,
        superseded_by,
    }
}

/// What is current for the name `id`: the current record of its decision,
/// or for one that does not count of what it leads to ([`Sources::reach`]).
/// The records are settled.
pub(crate) fn live_for<'a>(records: &'a [Record], id: &str) -> Option<&'a Record> {
    current_for(records, id).or_else(|| {
        let s = Sources::of(records);
        let area = &records[*s.index.get(id)?].area;
        current_for(records, &records[s.reach(records, area, id).ok()?].id)
    })
}

/// How the topics of two records of one decision come together: the names
/// on the shortest way from one topic to the other, each as the record that
/// names and the record that stands for what it names. Empty when both have
/// the same topic, or no name joins them.
pub(crate) fn joined_by<'a>(
    records: &'a [Record],
    x: &Record,
    y: &Record,
) -> Vec<(&'a Record, &'a Record)> {
    let links = links(records, &Sources::of(records));
    let topic = |i: usize| (records[i].area.as_str(), records[i].topic.as_str());
    let goal = (y.area.as_str(), y.topic.as_str());
    let start = (x.area.as_str(), x.topic.as_str());
    let mut ways = vec![(start, Vec::new())];
    let mut k = 0;
    while let Some((at, way)) = ways.get(k).cloned() {
        if at == goal {
            return way;
        }
        for l in &links {
            let (a, b) = (topic(l.from), topic(l.to));
            let to = match at {
                t if t == a => b,
                t if t == b => a,
                _ => continue,
            };
            if ways.iter().all(|(t, _)| *t != to) {
                let mut w = way.clone();
                w.push((&records[l.by], &records[l.to]));
                ways.push((to, w));
            }
        }
        k += 1;
    }
    Vec::new()
}

/// The record that is current for the decision `id` belongs to, following
/// `superseded_by` in settled records: itself when it is current, `None`
/// when it waits or was rejected.
pub(crate) fn current_for<'a>(records: &'a [Record], id: &str) -> Option<&'a Record> {
    let find = |id: &str| records.iter().find(|r| r.id == id);
    let mut r = find(id)?;
    for _ in 0..records.len() {
        match r.superseded_by.as_deref() {
            Some(by) => r = find(by)?,
            None => break,
        }
    }
    (r.state == RecordState::Current).then_some(r)
}

/// The topics of `area` with a current record, each with that record's id,
/// sorted by topic. A pure function.
pub fn current_topics(records: &[Record], area: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = records
        .iter()
        .filter(|r| r.area == area && r.state == RecordState::Current)
        .map(|r| (r.topic.clone(), r.id.clone()))
        .collect();
    out.sort();
    out
}

/// How many topics of one area a topics list names before it counts the
/// rest.
pub const TOPICS_SHOWN: usize = 15;

/// The topics `ts` (topic, id) as a list: at most [`TOPICS_SHOWN`], then how
/// many more. A pure function.
pub fn topic_list(ts: &[(String, String)]) -> String {
    let mut l: Vec<String> = ts
        .iter()
        .take(TOPICS_SHOWN)
        .map(|(t, id)| format!("{t} ({id})"))
        .collect();
    if ts.len() > TOPICS_SHOWN {
        l.push(format!("and {} more", ts.len() - TOPICS_SHOWN));
    }
    l.join(", ")
}

/// The current topics of `areas` on one line: `area: topic (id), ...` per
/// area, areas apart by `; `, each area capped ([`topic_list`]). `None`
/// when none of the areas has one. A pure function.
pub fn topics_line(
    records: &[Record],
    areas: &std::collections::BTreeSet<String>,
) -> Option<String> {
    let parts: Vec<String> = areas
        .iter()
        .filter_map(|a| {
            let ts = current_topics(records, a);
            (!ts.is_empty()).then(|| format!("{a}: {}", topic_list(&ts)))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// One line counting the current topics of the areas not in `shown`, and
/// how to list them. `None` when there are none. A pure function.
pub fn other_topics_line(
    records: &[Record],
    shown: &std::collections::BTreeSet<String>,
) -> Option<String> {
    let mut areas = std::collections::BTreeSet::new();
    let n = records
        .iter()
        .filter(|r| r.state == RecordState::Current && !shown.contains(&r.area))
        .inspect(|r| {
            areas.insert(r.area.as_str());
        })
        .count();
    (n > 0).then(|| {
        format!(
            "{n} current topic{} in {} other area{} not listed here; the decisions tool lists an area's topics with their ids",
            if n == 1 { "" } else { "s" },
            areas.len(),
            if areas.len() == 1 { "" } else { "s" }
        )
    })
}

/// Work out every record's state from all records. First the versions of
/// one source (the `previous` chain): the latest version that counts stands
/// for it, whatever the times say, and supersedes the ones before. Then
/// the sources of one area that are linked by the same topic, or because one
/// names the other in `replaces`, are one decision: the one stated latest
/// is current, the others superseded by it, also a record that names one
/// stated after it. A waiting or rejected record stands for nothing and
/// replaces nothing itself; a name of one leads on to what that one
/// replaced, else to its topic. The result does not depend on the order of the records.
pub fn settle(records: &mut [Record]) {
    let s = decide(records);
    let mut depth: BTreeMap<String, usize> = BTreeMap::new();
    for ((r, by), d) in records.iter_mut().zip(s.superseded_by).zip(s.depth) {
        r.state = if r.rejected.is_some() {
            RecordState::Rejected
        } else if !r.counts() {
            RecordState::Proposed
        } else if by.is_some() {
            RecordState::Superseded
        } else {
            RecordState::Current
        };
        r.superseded_by = by;
        depth.insert(r.id.clone(), d);
    }
    records.sort_by_cached_key(|r| {
        (
            r.area.clone(),
            r.topic.clone(),
            Reverse((
                r.when().to_string(),
                r.position,
                r.session.clone(),
                depth.get(&r.id).copied(),
                r.id.clone(),
            )),
        )
    });
}

/// The file's text.
pub fn render(records: &[Record]) -> String {
    let mut s = String::from(
        "# Decisions\n\nGenerated by europenny from session notes (session_note, decision_confirm); do not edit by hand. One block per record, each value in JSON. A record is current, superseded (a later statement replaced it), proposed (waiting for the person) or rejected (the person said no). No record is ever removed; text is the reading session's summary, quote the person's words.\n",
    );
    for r in records {
        let _ = write!(s, "\n## {}\n", r.id);
        let v = serde_json::to_value(r).unwrap_or_default();
        for k in ORDER {
            if let Some(x) = v.get(k) {
                let _ = writeln!(s, "- {k}: {x}");
            }
        }
    }
    s
}

/// Parse the file strictly: the line number and the reason of the first
/// line that does not fit the format.
pub fn parse(text: &str) -> Result<Vec<Record>, String> {
    let mut out: Vec<Record> = Vec::new();
    let mut cur: Option<(String, serde_json::Map<String, serde_json::Value>, usize)> = None;
    let finish = |c: (String, serde_json::Map<String, serde_json::Value>, usize),
                  out: &mut Vec<Record>|
     -> Result<(), String> {
        let (id, map, line) = c;
        let mut r: Record = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|e| format!("line {line}: the record {id} is not complete: {e}"))?;
        r.id = id;
        if out.iter().any(|o| o.id == r.id) {
            return Err(format!("line {line}: the record {} appears twice", r.id));
        }
        out.push(r);
        Ok(())
    };
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if let Some(id) = line.strip_prefix("## ") {
            if let Some(c) = cur.take() {
                finish(c, &mut out)?;
            }
            let id = id.trim();
            let ok = id.strip_prefix("d-").is_some_and(|h| {
                h.len() == 10 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            });
            if !ok {
                return Err(format!(
                    "line {n}: `{id}` is not a record id (d- and ten hex digits)"
                ));
            }
            cur = Some((id.to_string(), serde_json::Map::new(), n));
            continue;
        }
        let Some((_, map, _)) = cur.as_mut() else {
            // The title and the note above the first record.
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        let Some((k, v)) = line.strip_prefix("- ").and_then(|l| l.split_once(": ")) else {
            return Err(format!("line {n}: not a `- key: value` line"));
        };
        if !ORDER.contains(&k) {
            return Err(format!("line {n}: unknown field `{k}`"));
        }
        let v: serde_json::Value = serde_json::from_str(v)
            .map_err(|e| format!("line {n}: the value of {k} is not JSON: {e}"))?;
        if map.insert(k.to_string(), v).is_some() {
            return Err(format!("line {n}: {k} appears twice"));
        }
    }
    if let Some(c) = cur.take() {
        finish(c, &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn rec(session: &str, stated: &str, position: usize, area: &str, topic: &str) -> Record {
        Record {
            id: record_id(session, position, topic),
            area: area.into(),
            topic: topic.into(),
            kind: Kind::Decision,
            state: RecordState::Current,
            text: format!("The person decided {topic}."),
            quote: "we do it \"next\" year\nreally".into(),
            before: None,
            after: None,
            asked: None,
            words: None,
            context_since: None,
            context_removed: None,
            session: session.into(),
            also_in: Vec::new(),
            position,
            stated: Some(stated.into()),
            recorded: "2026-12-18T10:00:00.000Z".into(),
            format: "origin".into(),
            by: "full".into(),
            proposal_reason: None,
            confirmed: None,
            rejected: None,
            not_in_latest_note: false,
            message_gone: None,
            message_unchecked: None,
            from: None,
            subject: None,
            key: None,
            value: None,
            unit: None,
            previous: None,
            replaces: None,
            superseded_by: None,
            withheld: None,
            review: None,
        }
    }

    #[test]
    fn the_latest_statement_is_current_whatever_the_order() {
        let old = rec("s-old", "2026-12-01T10:00:00.000Z", 3, "wohnen", "rent");
        let new = rec("s-new", "2026-12-09T10:00:00.000Z", 1, "wohnen", "rent");
        let other = rec("s-old", "2026-12-01T10:00:00.000Z", 4, "auto", "lease");
        for order in [
            vec![old.clone(), new.clone(), other.clone()],
            vec![new.clone(), other.clone(), old.clone()],
        ] {
            let mut rs = order;
            settle(&mut rs);
            let get = |id: &str| rs.iter().find(|r| r.id == id).unwrap().clone();
            assert_eq!(get(&new.id).state, RecordState::Current);
            assert_eq!(get(&old.id).state, RecordState::Superseded);
            assert_eq!(get(&old.id).superseded_by.as_deref(), Some(new.id.as_str()));
            assert_eq!(get(&other.id).state, RecordState::Current);
        }
        // A waiting proposal changes nothing; confirmed, it competes.
        let mut prop = rec("s-late", "2026-12-15T10:00:00.000Z", 1, "wohnen", "rent");
        prop.proposal_reason = Some("the sheet differs".into());
        let mut rs = vec![old.clone(), new.clone(), prop.clone()];
        settle(&mut rs);
        assert_eq!(
            rs.iter().find(|r| r.id == prop.id).unwrap().state,
            RecordState::Proposed
        );
        assert_eq!(
            rs.iter().find(|r| r.id == new.id).unwrap().state,
            RecordState::Current
        );
        for r in &mut rs {
            if r.id == prop.id {
                r.confirmed = Some("2026-12-16T10:00:00Z".into());
            }
        }
        settle(&mut rs);
        assert_eq!(
            rs.iter().find(|r| r.id == prop.id).unwrap().state,
            RecordState::Current
        );
        for r in &mut rs {
            if r.id == prop.id {
                r.rejected = Some("2026-12-17T10:00:00Z".into());
            }
        }
        settle(&mut rs);
        assert_eq!(
            rs.iter().find(|r| r.id == prop.id).unwrap().state,
            RecordState::Rejected
        );
        assert_eq!(
            rs.iter().find(|r| r.id == new.id).unwrap().state,
            RecordState::Current
        );
        // Same session end: the later position wins.
        let a = rec("s", "2026-12-01T10:00:00.000Z", 1, "x", "t");
        let b = rec("s", "2026-12-01T10:00:00.000Z", 2, "x", "t");
        let mut rs = vec![b.clone(), a.clone()];
        settle(&mut rs);
        assert_eq!(rs[0].id, b.id);
        assert_eq!(rs[0].state, RecordState::Current);
    }

    #[test]
    fn a_rejection_blocks_the_same_message_and_the_same_statement() {
        let mut no = rec("s1", "2026-12-01T10:00:00.000Z", 3, "wohnen", "rent");
        let same_msg = rec("s1", "2026-12-01T10:00:00.000Z", 3, "wohnen", "other-topic");
        let fork = rec("s1-fork", "2026-12-01T10:00:00.000Z", 7, "auto", "lease");
        let other = rec("s1", "2026-12-01T10:05:00.000Z", 4, "wohnen", "rent");
        assert!(!no.blocks(&same_msg), "not rejected yet");
        assert!(no.same_statement(&fork) && !no.same_statement(&other));
        no.rejected = Some("2026-12-02T10:00:00Z".into());
        assert!(no.blocks(&same_msg) && no.blocks(&fork) && !no.blocks(&other));
        let mut untimed = fork.clone();
        untimed.stated = None;
        assert!(!untimed.same_statement(&untimed.clone()));
    }

    #[test]
    fn the_file_round_trips() {
        let mut a = rec("s1", "2026-12-01T10:00:00.000Z", 3, "wohnen", "rent");
        a.kind = Kind::Fact;
        a.subject = Some("lease-1".into());
        a.key = Some("rent".into());
        a.value = Some("910.00".into());
        a.unit = Some("EUR".into());
        a.proposal_reason = Some("the sheet says 900.00 EUR".into());
        a.asked = Some("...soll ich das notieren?".into());
        a.not_in_latest_note = true;
        a.by = "unattended".into();
        a.before = Some("Vorher.".into());
        a.after = Some("Nachher.".into());
        a.words = Some(words_digest("Vorher. Ja.  Nachher."));
        a.also_in = vec!["s1-fork".into()];
        let b = rec("s2", "2026-12-02T10:00:00.000Z", 1, "auto", "lease-end");
        let mut rs = vec![a, b];
        settle(&mut rs);
        let text = render(&rs);
        assert!(
            text.contains("- quote: \"we do it \\\"next\\\" year\\nreally\""),
            "{text}"
        );
        assert_eq!(parse(&text).unwrap(), rs);
        assert_eq!(parse("# Decisions\n\nnote\n").unwrap(), vec![]);
        // A file from before the digest of the message existed still parses.
        let older: String = text
            .lines()
            .filter(|l| !l.starts_with("- words: "))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(older.len() < text.len());
        assert!(parse(&older).unwrap().iter().all(|r| r.words.is_none()));
        // Strict: hand edits stop the write.
        for (bad, why) in [
            (text.replace("- area: \"auto\"", "- area: auto"), "not JSON"),
            (
                text.replace("- kind: \"decision\"", "- mood: \"x\""),
                "unknown field",
            ),
            (
                text.replace("- kind: \"decision\"", "kind: decision"),
                "not a `- key",
            ),
            (text.replace("## d-", "## x-"), "not a record id"),
            (text.replace("- kind: \"decision\"\n", ""), "not complete"),
            (
                format!(
                    "{text}{}",
                    text.lines().skip(3).collect::<Vec<_>>().join("\n")
                ),
                "twice",
            ),
        ] {
            let e = parse(&bad).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        assert_eq!(Kind::parse("answer"), Some(Kind::Answer));
        assert_eq!(Kind::parse("wish"), None);
        assert_eq!(Kind::Fact.as_str(), "fact");
        assert_eq!(RecordState::Rejected.as_str(), "rejected");
        assert!(text.contains("- not_in_latest_note: true"), "{text}");
        assert!(!text.contains("- not_in_latest_note: false"), "{text}");
        assert_eq!(record_id("s", 1, "t"), record_id("s", 1, "t"));
        assert_ne!(record_id("s", 1, "t"), record_id("s", 2, "t"));
        assert_ne!(record_id("s", 1, "t"), record_id("s", 1, "u"));
        // The version id carries the words around the quote.
        let id = |context: &str| version_id("s", 1, "t", "q", context, "d-0000000000");
        assert_eq!(id("x"), id("x"));
        assert_ne!(id("x"), id("y"));
        assert_eq!(words_digest("a  b\n"), words_digest("a b"));
    }

    #[test]
    fn the_words_around_a_quote_are_compared_as_stored() {
        let mut a = rec("s", "2026-12-01T10:00:00.000Z", 1, "x", "t");
        a.after = Some("Und  dann.".into());
        let mut b = a.clone();
        b.after = Some("Und dann.".into());
        assert!(!a.words_differ(&b));
        assert_eq!(a.context(), b.context());
        b.after = None;
        assert!(a.words_differ(&b));
        // With both digests, they decide.
        a.words = Some(words_digest("eins"));
        assert!(a.words_differ(&b), "one has none: the sentences decide");
        b.words = a.words.clone();
        assert!(!a.words_differ(&b));
        b.words = Some(words_digest("zwei"));
        assert!(a.words_differ(&b));
        // What it answers counts for a short quote only.
        b = a.clone();
        b.asked = Some("Soll ich?".into());
        assert_ne!(a.context(), b.context());
        a.quote = "x".repeat(80);
        b.quote = a.quote.clone();
        assert_eq!(a.context(), b.context());
    }
}
