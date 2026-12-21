//! The decision records: `_europenny/decisions.md`.
//!
//! One block per record: a `## <id>` heading, then one `- key: value` line
//! per field, each value a JSON value (strings quoted), in a fixed order.
//! Readable as markdown, parsed strictly: a line the format does not know
//! stops the write, so a hand edit is never overwritten silently.
//!
//! A record is identified by (session, position, topic) and is never
//! removed: a later note leaves it alone, the person can reject it. Records
//! compete per (area, topic): of those that are not rejected and not
//! waiting for the person, the one stated latest (the time of its own
//! typed message, then position, then session id) is `current`, the
//! others are `superseded`. The states are worked out again on every
//! write, so the order in which sessions are read does not matter.

use std::cmp::Ordering;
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
    /// The sentence directly after the quote in the same typed message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// The end of the assistant's text right before the message, taken
    /// from the transcript: what a short answer answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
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
    /// the note named it. It supersedes it unless it was stated before it.
    /// Records written before `previous` existed hold an earlier version here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
}

/// The fields in the order they are written.
const ORDER: [&str; 28] = [
    "area",
    "topic",
    "kind",
    "state",
    "text",
    "quote",
    "before",
    "after",
    "asked",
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
    "from",
    "subject",
    "key",
    "value",
    "unit",
    "previous",
    "replaces",
    "superseded_by",
];

/// The id of a record: `d-` and ten hex digits over session, position and
/// topic, so the same statement read again keeps its id.
pub fn record_id(session: &str, position: usize, topic: &str) -> String {
    let h = europenny_facts::sha256_hex(format!("{session}\n{position}\n{topic}").as_bytes());
    format!("d-{}", h.get(..10).unwrap_or(&h))
}

/// The id of a later version of a record: the same session, position and
/// topic with other words (a message the client rewrote), after the version
/// `previous`. The same words after the same version keep their id; words
/// that come back after another version get a new one.
pub fn version_id(
    session: &str,
    position: usize,
    topic: &str,
    quote: &str,
    previous: &str,
) -> String {
    let q = crate::transcript::collapse(quote);
    let h = europenny_facts::sha256_hex(
        format!("{session}\n{position}\n{topic}\n{q}\n{previous}").as_bytes(),
    );
    format!("d-{}", h.get(..10).unwrap_or(&h))
}

impl Record {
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

/// The replacements by name that take effect: for each record that counts
/// and names in `replaces` a record of the same area that counts and was
/// not stated after it, the named record's id and the replacer's id. A
/// pure decision on the records.
pub fn named_replacements(records: &[Record]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for r in records.iter().filter(|r| r.counts()) {
        let Some(x) = r.replaces.as_deref() else {
            continue;
        };
        if let Some(old) = records
            .iter()
            .find(|o| o.id == x && o.id != r.id && o.area == r.area && o.counts())
            && later(old, r) != Ordering::Greater
        {
            // Two that name the same record: the later one replaces it.
            match out
                .get(x)
                .and_then(|w: &String| records.iter().find(|o| &o.id == w))
            {
                Some(w) if later(w, r) != Ordering::Less => {}
                _ => {
                    out.insert(x.to_string(), r.id.clone());
                }
            }
        }
    }
    out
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

/// Work out every record's state from all records: per (area, topic) the
/// latest record that counts is current, the others that count are
/// superseded; a record another one replaces by name (`replaces`, see
/// [`named_replacements`]) is superseded by it whatever its topic; rejected
/// ones are rejected, waiting ones proposed.
pub fn settle(records: &mut [Record]) {
    let mut latest: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (i, r) in records.iter().enumerate() {
        if !r.counts() {
            continue;
        }
        let k = (r.area.clone(), r.topic.clone());
        match latest.get(&k) {
            Some(&j) if later(&records[j], r) != Ordering::Less => {}
            _ => {
                latest.insert(k, i);
            }
        }
    }
    let winners: BTreeMap<(String, String), String> = latest
        .iter()
        .map(|(k, &i)| (k.clone(), records[i].id.clone()))
        .collect();
    let mut replaced = named_replacements(records);
    // A later version supersedes its previous one, whatever its area.
    for r in records.iter().filter(|r| r.counts()) {
        if let Some(p) = r.previous.as_deref()
            && records
                .iter()
                .any(|o| o.id == p && o.id != r.id && o.counts())
        {
            replaced
                .entry(p.to_string())
                .or_insert_with(|| r.id.clone());
        }
    }
    for r in records.iter_mut() {
        if r.rejected.is_some() {
            r.state = RecordState::Rejected;
            r.superseded_by = None;
        } else if !r.counts() {
            r.state = RecordState::Proposed;
            r.superseded_by = None;
        } else if let Some(by) = replaced.get(&r.id) {
            r.state = RecordState::Superseded;
            r.superseded_by = Some(by.clone());
        } else {
            let w = winners.get(&(r.area.clone(), r.topic.clone()));
            if w == Some(&r.id) {
                r.state = RecordState::Current;
                r.superseded_by = None;
            } else {
                r.state = RecordState::Superseded;
                r.superseded_by = w.cloned();
            }
        }
    }
    records.sort_by(|a, b| {
        (a.area.as_str(), a.topic.as_str())
            .cmp(&(b.area.as_str(), b.topic.as_str()))
            .then_with(|| later(b, a))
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
            from: None,
            subject: None,
            key: None,
            value: None,
            unit: None,
            previous: None,
            replaces: None,
            superseded_by: None,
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
    }
}
