//! Random histories of strands against a second, plain reading of the
//! rules. Seeded: the same histories in every run.

use super::*;

/// A small deterministic generator (xorshift).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n as u64) as usize
    }
}

/// Project and name; a history on disk has the first two.
const STRANDS: [(&str, &str); 12] = [
    ("birch", "spec"),
    ("birch", "training"),
    ("birch", "roof"),
    ("birch", "menu"),
    ("birch", "wiki"),
    ("alder", "spec"),
    ("alder", "invoice"),
    ("alder", "poster"),
    ("alder", "badge"),
    ("cedar", "spec"),
    ("cedar", "garden"),
    ("cedar", "lamp"),
];
const SESSIONS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Say {
    Open,
    OpenTo,
    OpenAgreed,
    To,
    Agreed,
    SetDay,
    Target,
    End,
    Undo,
    Touch,
    Unfirm,
    Settle,
    Wait,
    WaitMe,
    Clear,
}
use Say::*;

const KINDS: [Say; 19] = [
    To, Open, OpenTo, OpenAgreed, OpenTo, Agreed, SetDay, Target, Unfirm, Settle, End, End, Undo,
    Touch, Touch, Wait, Wait, WaitMe, Clear,
];

/// A message on day `t` of the chat `s`: a line for some of the strands.
#[derive(Clone, Debug)]
struct Event {
    t: usize,
    s: usize,
    lines: Vec<(usize, Say)>,
    night: bool,
    /// The night it was noted in, when by an unattended run.
    noted: usize,
}

impl Event {
    /// Before the day's messages.
    fn noted_at(&self) -> String {
        format!("{}T03:00:00Z", said_on(self.noted))
    }
}

/// One strand by the rules.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
    seen: bool,
    live: bool,
    open: Option<String>,
    /// The day of its `open`, and of its newest line.
    since: Option<String>,
    last: String,
    to: Option<String>,
    waits: Option<String>,
    /// The day from which its present turn runs.
    waits_since: Option<String>,
    due: Option<String>,
    is: DueIs,
    /// What is open is the word of an unattended run.
    night: bool,
    /// What unattended runs said is open that nothing has settled, and when; and whether these are all there is.
    hints: Vec<(String, String)>,
    only_night: bool,
}

impl Model {
    fn say(&mut self, t: usize, k: Say) {
        let opens = matches!(k, Open | OpenTo | OpenAgreed);
        let firm = matches!(k, OpenAgreed | Agreed | SetDay);
        if !self.seen || !self.live && (opens || firm || k == To) {
            *self = Model {
                seen: true,
                live: true,
                open: self.open.take(),
                since: self.since.take(),
                is: DueIs::Proposed,
                ..Model::default()
            };
        }
        if opens {
            (self.open, self.since) = (Some(format!("open {t}")), Some(said_on(t)));
        }
        if firm {
            self.due = Some(date_of(t));
            self.is = if k == SetDay {
                DueIs::Set
            } else {
                DueIs::Agreed
            };
        }
        match k {
            To | OpenTo => self.to = Some(format!("P{t}")),
            Target if !self.is.is_firm() => self.due = Some(date_of(t)),
            End => self.live = false,
            Undo => self.live = true,
            Unfirm => (self.due, self.is) = (Some(date_of(t)), DueIs::Proposed),
            Wait => self.wait(t, &format!("W{}", t % 2)),
            WaitMe => self.wait(t, "me"),
            Clear => {
                (self.due, self.is) = (None, DueIs::Proposed);
                (self.to, self.waits, self.waits_since) = (None, None, None);
            }
            _ => {}
        }
        self.last = said_on(t);
    }

    /// The turn is `who`'s; it runs on when it was theirs already.
    fn wait(&mut self, t: usize, who: &str) {
        if self.waits.as_deref() != Some(who) {
            (self.waits, self.waits_since) = (Some(who.into()), Some(said_on(t)));
        }
    }

    /// Its place in the view on `today`, if it has one, and what orders it
    /// there: the smaller first.
    fn place(&self, today: chrono::NaiveDate) -> Option<(usize, i64)> {
        let days = |d: &str| (today - europenny_facts::parse_iso_date(d).unwrap()).num_days();
        let late = self.due.as_deref().filter(|_| self.is.is_firm()).map(days);
        let quiet = days(&self.last);
        let mine = self.waits.as_deref() == Some("me");
        let others = self.waits.is_some() && !mine;
        let waited = self.waits_since.as_deref().map_or(0, days);
        let promise = self.to.is_some() || late.is_some();
        if let Some(late) = late.filter(|l| *l >= -7) {
            return Some((usize::from(late <= 0), -late));
        }
        if self.to.is_some() && late.is_none() && !others {
            return Some((2, -self.since.as_deref().map_or(0, days)));
        }
        if !promise && quiet > 60 || !mine && !(others && waited > 14) {
            return None;
        }
        Some((
            4 + usize::from(!mine) + if promise { 0 } else { 2 },
            -if mine { quiet } else { waited },
        ))
    }
}

fn said_on(t: usize) -> String {
    format!("2026-12-{:02}", t + 1)
}

fn date_of(t: usize) -> String {
    format!("2027-02-{:02}", t + 1)
}

fn words(t: usize) -> String {
    format!("Statement number {t} of the person about the matter.")
}

/// Whether the attended lines on the strand `i` settle a hint of day `t`: one
/// that says so after the night it was `noted` in, or an end on its day or
/// later that is not taken back.
fn is_settled(said: &[&Event], i: usize, t: usize, noted: usize) -> bool {
    let mut by_end = false;
    for e in said.iter().filter(|e| !e.night && e.t >= t) {
        for (_, k) in e.lines.iter().filter(|l| l.0 == i) {
            let wakes = matches!(k, Open | OpenTo | OpenAgreed | Agreed | SetDay | To);
            if *k == Settle && e.t >= noted || by_end && wakes {
                return true;
            }
            by_end = *k == End || by_end && *k != Undo;
        }
    }
    by_end
}

/// The first `n` strands after `said`, whatever the order it is given in:
/// what unattended runs say fills only what no attended line says.
fn model(said: &[Event], n: usize) -> Vec<Model> {
    let mut said: Vec<&Event> = said.iter().collect();
    said.sort_by_key(|e| e.t);
    let fold = |night: bool| {
        let mut out = vec![Model::default(); n];
        for e in said.iter().filter(|e| e.night == night) {
            for (i, k) in &e.lines {
                out[*i].say(e.t, *k);
            }
        }
        out
    };
    let mut out = fold(false);
    for (i, (m, hint)) in out.iter_mut().zip(fold(true)).enumerate() {
        let mut hints = Vec::new();
        for e in said.iter().filter(|e| e.night) {
            if e.lines.contains(&(i, Open)) && !is_settled(&said, i, e.t, e.noted) {
                hints.push((format!("open {}", e.t), said_on(e.t)));
            }
        }
        if !m.seen {
            *m = Model {
                night: hint.seen,
                only_night: hint.open.is_some(),
                ..hint
            };
        } else if m.open.is_none() && hint.open.is_some() {
            (m.open, m.since, m.night) = (hint.open, hint.since, true);
            let said_more = m.to.is_some() || m.waits.is_some() || m.due.is_some();
            if m.live && !said_more {
                match hints.last() {
                    Some((o, on)) => (m.open, m.since) = (Some(o.clone()), Some(on.clone())),
                    None => m.live = false,
                }
            }
        }
        m.hints = hints;
    }
    out
}

/// The first `n` strands as the model reads them.
fn read(all: &[Strand], n: usize) -> Vec<Model> {
    let one = |(project, name): &(&str, &str)| {
        let s = all
            .iter()
            .find(|s| s.project == *project && s.name == *name);
        s.map_or(Model::default(), |s| Model {
            seen: true,
            live: s.is_live(),
            open: s.open.clone(),
            since: s.open_since.clone(),
            last: s.last[..10].to_string(),
            to: s.to.clone(),
            waits: s.waits_for.clone(),
            waits_since: s.waits_since.clone(),
            due: s.due.clone(),
            is: s.due_is,
            night: s.unattended,
            hints: s
                .hints
                .iter()
                .map(|h| (h.open.clone(), h.at[..10].to_string()))
                .collect(),
            only_night: s.only_night(),
        })
    };
    STRANDS[..n].iter().map(one).collect()
}

/// The fields of a line of kind `k` said on day `t`.
fn fields(n: usize, t: usize, k: Say) -> Value {
    let (project, name) = STRANDS[n];
    let mut l =
        json!({"area": format!("projects/{project}"), "strand": name, "done": format!("did {t}")});
    let mut set = |f: &str, v: Value| l[f] = v;
    if matches!(k, Open | OpenTo | OpenAgreed) {
        set("open", json!(format!("open {t}")));
    }
    if matches!(k, Agreed | OpenAgreed | SetDay) {
        set("due", json!(date_of(t)));
        set("due_is", json!(if k == SetDay { "set" } else { "agreed" }));
        set("quote", json!(words(t)));
    }
    match k {
        To | OpenTo => set("to", json!(format!("P{t}"))),
        Target => set("due", json!(date_of(t))),
        End => {
            set("ended", json!(true));
            set("quote", json!(words(t)));
        }
        Undo => set("ended", json!(false)),
        Unfirm => {
            set("due", json!(date_of(t)));
            set("due_is", json!("proposed"));
        }
        Settle => set("hint_settled", json!(true)),
        Wait => set("waits_for", json!(format!("W{}", t % 2))),
        WaitMe => set("waits_for", json!("me")),
        Clear => {
            for f in ["due", "to", "waits_for"] {
                set(f, json!(""));
            }
        }
        _ => {}
    }
    l
}

/// `len` messages about the first `n` strands. `night`: an unattended line
/// is one it may give.
fn history(r: &mut Rng, len: usize, n: usize, night: bool) -> Vec<Event> {
    let mut one = |t: usize| {
        let by_night = r.below(3) == 0;
        let mut lines = Vec::new();
        for i in 0..n {
            if r.below(2) == 0 {
                let k = match by_night && night {
                    true => [Open, Touch][r.below(2)],
                    false => KINDS[r.below(KINDS.len())],
                };
                lines.push((i, k));
            }
        }
        Event {
            t,
            s: r.below(SESSIONS),
            lines,
            night: by_night,
            noted: t + 1 + r.below(5),
        }
    };
    (0..len).map(&mut one).collect()
}

/// `events` in an order that keeps that of each chat.
fn shuffled(r: &mut Rng, events: &[Event]) -> Vec<Event> {
    let mut left = events.to_vec();
    let mut out = Vec::new();
    while !left.is_empty() {
        let s = left[r.below(left.len())].s;
        let i = left.iter().position(|e| e.s == s).unwrap();
        out.push(left.remove(i));
    }
    out
}

/// The lines of a turn as the client writes them: message, reply, end.
fn turn(sid: &str, id: usize, up: Option<usize>, t: usize, said: &str) -> Vec<String> {
    let row = |u: String, up: Option<String>, m: usize, more: Value| {
        let mut o = json!({"uuid": u, "parentUuid": up, "sessionId": sid,
            "timestamp": format!("2026-12-{:02}T09:{m:02}:00.000Z", t + 1),
            "cwd": "/model/project", "isSidechain": false});
        o.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        o.to_string()
    };
    vec![
        row(
            format!("m{id}"),
            up.map(|x| format!("d{x}")),
            1,
            json!({"type": "user", "promptSource": "typed", "origin": {"kind": "human"},
                "message": {"role": "user", "content": said}}),
        ),
        row(
            format!("a{id}"),
            Some(format!("m{id}")),
            2,
            json!({"type": "assistant", "message": {"role": "assistant",
                "content": [{"type": "text", "text": "Noted."}]}}),
        ),
        row(
            format!("d{id}"),
            Some(format!("a{id}")),
            3,
            json!({"type": "system", "subtype": "turn_duration", "durationMs": 1}),
        ),
    ]
}

/// A data folder with the chats of a history.
struct Chats {
    w: World,
    /// Per chat the day of each message and its lines.
    turns: Vec<Vec<(usize, Vec<String>)>>,
}

impl Chats {
    fn new(events: &[Event]) -> Chats {
        let mut turns = vec![Vec::new(); SESSIONS];
        for e in events {
            let of: &mut Vec<(usize, Vec<String>)> = &mut turns[e.s];
            let id = of.len();
            let sid = format!("s-{}", e.s);
            of.push((e.t, turn(&sid, id, id.checked_sub(1), e.t, &words(e.t))));
        }
        let c = Chats {
            w: World::new(&["birch"]),
            turns,
        };
        for s in 0..SESSIONS {
            c.put(s, &[]);
        }
        c
    }

    fn text(&self, s: usize, turns: usize) -> String {
        let of = &self.turns[s][..turns];
        let lines: Vec<&str> = of.iter().flat_map(|t| &t.1).map(String::as_str).collect();
        lines.join("\n") + "\n"
    }

    /// Writes the chat `s` with `more` at its end.
    fn put(&self, s: usize, more: &[String]) {
        if self.turns[s].is_empty() {
            return;
        }
        let id = format!("s-{s}");
        let p = self.w.root.join("p").join(format!("{id}.jsonl"));
        let mut text = self.text(s, self.turns[s].len());
        for l in more {
            text += &format!("{l}\n");
        }
        std::fs::write(&p, text).unwrap();
        let input =
            json!({"session_id": id, "transcript_path": p, "hook_event_name": "SessionEnd"});
        mark(&self.w.data, input.to_string().as_bytes(), NOW, false).unwrap();
        sweep(&self.w.data, NOW, false).unwrap();
    }

    fn position(&self, e: &Event) -> usize {
        self.turns[e.s].iter().position(|t| t.0 == e.t).unwrap() + 1
    }

    fn lines(&self, e: &Event) -> Vec<Value> {
        let pos = self.position(e);
        let line = |(n, k): &(usize, Say)| {
            let mut l = fields(*n, e.t, *k);
            l["position"] = json!(pos);
            l
        };
        e.lines.iter().map(line).collect()
    }

    /// The stamp of the chat of `e` read up to its turn.
    fn stamp(&self, e: &Event) -> String {
        let text = self.text(e.s, self.position(e));
        let hash = europenny_facts::sha256_hex(text.as_bytes());
        format!("{}:{}", text.len(), &hash[..20])
    }

    /// Notes the message of `e`, read up to its turn.
    fn note(&self, e: &Event) -> Result<NoteOutcome, SessionError> {
        let mut d = json!({"session": format!("s-{}", e.s),
            "stamp": self.stamp(e), "log": self.lines(e)});
        if e.lines.is_empty() {
            d["log"] = json!([{"area": AREA, "done": "Read it."}]);
        }
        match e.night {
            true => self.w.send(d, &e.noted_at(), By::Unattended),
            false => self.w.send(d, NOW, By::Full),
        }
    }

    /// Notes the chat `s` again, with the lines of `said`: read up to the
    /// last of them, or to its `end`.
    fn reread(&self, s: usize, said: &[Event], end: bool) {
        let of: Vec<&Event> = said.iter().filter(|e| e.s == s).collect();
        let log: Vec<Value> = of.iter().flat_map(|e| self.lines(e)).collect();
        if log.is_empty() {
            return;
        }
        let mut d = json!({"reread": true, "log": log});
        if let Some(last) = of.last().filter(|_| !end) {
            d["stamp"] = json!(self.stamp(last));
        }
        self.w.note(&format!("s-{s}"), d).unwrap();
    }

    fn state(&self) -> Vec<Model> {
        let c = project_card(&self.w.data, "birch").unwrap();
        let all: Vec<Strand> = c.strands.into_iter().chain(c.ended_strands).collect();
        read(&all, 2)
    }
}

/// The answer `told` names every day, person and turn a strand had and has
/// no longer, and its end.
fn nothing_lost(was: &[Model], now: &[Model], told: &[String], shown: &str) {
    for ((was, now), (project, name)) in was.iter().zip(now).zip(STRANDS) {
        let head = format!("strand {project} / {name}");
        let told = told.iter().find(|x| x.starts_with(&head));
        let told = told.map_or("", String::as_str);
        let lost = told.split_once("; no longer: ").map_or("", |x| x.1);
        for (was, now) in [
            (&was.due, &now.due),
            (&was.to, &now.to),
            (&was.waits, &now.waits),
        ] {
            let gone = was.as_ref().filter(|_| was != now);
            assert!(gone.is_none_or(|g| lost.contains(g)), "{told}\n{shown}");
        }
        assert!(
            now.live || !was.live || told.contains(" ended: ") || told.contains(" closed: "),
            "{told}\n{shown}"
        );
    }
}

/// One history: noted in a shuffled order, one chat read again in between,
/// its last message taken back at the end.
fn run(r: &mut Rng) {
    let len = 4 + r.below(6);
    let events = history(r, len, 2, false);
    let c = Chats::new(&events);
    let mut said: Vec<Event> = Vec::new();
    let order = shuffled(r, &events);
    let again = r.below(order.len());
    for (i, e) in order.iter().enumerate() {
        let was = c.state();
        let mut e = e.clone();
        // Refused: more than words from an unattended run, and a strand that
        // no line opened or ended.
        let words = |k: &Say| matches!(k, Open | Touch);
        let new =
            |n: &usize, k: &Say| !was[*n].seen && !matches!(k, Open | OpenTo | OpenAgreed | End);
        let bad = |(n, k): &(usize, Say)| e.night && !words(k) || new(n, k);
        if e.lines.iter().any(bad) {
            assert!(c.note(&e).is_err(), "{said:?}\nthen {e:?}");
            assert_eq!(c.state(), was, "{said:?}\nthen {e:?}");
            let kept: Vec<(usize, Say)> = e
                .lines
                .iter()
                .map(|(n, k)| (*n, if e.night && !words(k) { Touch } else { *k }))
                .filter(|(n, k)| !new(n, k))
                .collect();
            e.lines = kept;
        }
        let out = c
            .note(&e)
            .unwrap_or_else(|x| panic!("{x}\n{said:?}\nthen {e:?}"));
        let shown = format!("{said:?}\nthen {e:?}");
        said.push(e.clone());
        let now = c.state();
        assert_eq!(now, model(&said, 2), "{shown}");
        let card = c.w.card("birch");
        for (m, (_, name)) in now.iter().zip(STRANDS) {
            for (open, on) in &m.hints {
                let hint = format!("unconfirmed  {name}: \"{open}\" (night run, {on};");
                assert!(card.contains(&hint), "{hint}\n{card}\n{shown}");
            }
        }
        nothing_lost(&was, &now, &out.strands, &shown);
        if i == again {
            // Read again with the person: its lines are attended now.
            c.reread(e.s, &said, false);
            for x in said.iter_mut().filter(|x| x.s == e.s) {
                x.night = false;
            }
            assert_eq!(c.state(), model(&said, 2), "read again\n{shown}");
        }
    }
    // The last message of a chat is taken back: its lines do not count.
    let s = r.below(SESSIONS);
    let n = c.turns[s].len();
    if n > 1 {
        let gone = c.turns[s][n - 1].0;
        let sid = format!("s-{s}");
        let mut more = turn(&sid, n, Some(n - 2), 18, "Something else entirely then.");
        more.insert(1, crate::rewind_tests::rewound().replace("s-rewound", &sid));
        c.put(s, &more);
        said.retain(|e| e.t != gone);
        assert_eq!(c.state(), model(&said, 2), "without {gone}\n{said:?}");
        c.reread(s, &said, true);
        for x in said.iter_mut().filter(|x| x.s == s) {
            x.night = false;
        }
        assert_eq!(
            c.state(),
            model(&said, 2),
            "read again without {gone}\n{said:?}"
        );
    }
}

#[test]
fn random_histories_follow_the_rules() {
    std::thread::scope(|scope| {
        for seed in 1..=4u64 {
            scope.spawn(move || {
                let mut r = Rng(seed * 7919 + 17);
                for _ in 0..3 {
                    run(&mut r);
                }
            });
        }
    });
}

/// The note of `e` as if said on day `at`, noted at `noted`.
fn note_of(e: &Event, at: usize, noted: usize) -> SessionNote {
    let v = json!({"session": format!("s-{}", e.s), "transcript": "/t/x.jsonl", "stamp": "1:0",
        "format": "origin", "ended": NOW, "noted": format!("2026-12-20T10:{noted:02}:00Z"), "nothing": false});
    let mut n: SessionNote = serde_json::from_value(v).unwrap();
    if e.night {
        n.noted = e.noted_at();
    }
    for (i, k) in &e.lines {
        let mut l = fields(*i, e.t, *k);
        l["at"] = json!(format!("{}T09:00:00.000Z", said_on(at)));
        l["position"] = json!(e.t + 1);
        if e.night {
            l["unattended"] = json!(true);
        }
        n.log.push(serde_json::from_value(l).unwrap());
    }
    n
}

/// The fold alone, on many more histories: the notes in any order, with any
/// time of noting, also with two chats at one time, give one state.
#[test]
fn notes_in_any_order_give_one_state() {
    let mut r = Rng(4242);
    for _ in 0..1_000 {
        let len = 2 + r.below(12);
        let events = history(&mut r, len, 2, true);
        let plain: Vec<SessionNote> = events.iter().map(|e| note_of(e, e.t, 0)).collect();
        assert_eq!(read(&strands(&plain), 2), model(&events, 2), "{events:?}");
        // The answer to the note of any one of them, sent last.
        let mut before = plain.clone();
        let last = before.remove(r.below(plain.len()));
        let (was, now) = (strands(&before), strands(&plain));
        let told = crate::strand::told(&was, &now, &last.log, &[], By::Full);
        nothing_lost(
            &read(&was, 2),
            &read(&now, 2),
            &told,
            &format!("{events:?}"),
        );
        // Days 2 and 3 fall together, and so on.
        let mut one: Option<Vec<Strand>> = None;
        for _ in 0..3 {
            let order = shuffled(&mut r, &events);
            let notes = order.iter().enumerate();
            let notes: Vec<SessionNote> =
                notes.map(|(i, e)| note_of(e, e.t.div_ceil(2), i)).collect();
            let s = strands(&notes);
            assert_eq!(*one.get_or_insert_with(|| s.clone()), s, "{events:?}");
        }
    }
}

/// The view over twelve strands of three projects: what it shows, in which
/// order, and that the rest is counted.
#[test]
fn the_view_cuts_what_matters_least() {
    let mut r = Rng(977);
    let first = europenny_facts::parse_iso_date("2026-12-14").unwrap();
    for _ in 0..1_000 {
        let len = 1 + r.below(12);
        let events = history(&mut r, len, STRANDS.len(), true);
        let notes: Vec<SessionNote> = events.iter().map(|e| note_of(e, e.t, 0)).collect();
        let today = first + chrono::Days::new(r.below(80) as u64);
        let mut want: Vec<(usize, i64, (&str, &str))> = Vec::new();
        let all = model(&events, STRANDS.len());
        for (m, of) in all.iter().zip(STRANDS) {
            if let Some((_, on)) = m.hints.last() {
                let on = europenny_facts::parse_iso_date(on).unwrap();
                want.push((3, -(today - on).num_days(), of));
            }
            if !m.live || m.only_night {
                continue;
            }
            want.extend(m.place(today).map(|(rank, first)| (rank, first, of)));
        }
        want.sort();
        let mut shown: Vec<(&str, &str)> = Vec::new();
        for (rank, _, of) in want {
            let same = shown.iter().filter(|x| x.0 == of.0).count();
            if rank == 0 || shown.len() < 7 && same < 3 {
                shown.push(of);
            }
        }
        let live = all.iter().filter(|m| m.live).count();
        let want_hints = all.iter().filter(|m| !m.hints.is_empty()).count();
        let now = now_view(&strands(&notes), &["alder", "birch", "cedar"], today);
        let Some(now) = now else {
            assert_eq!((live, want_hints), (0, 0));
            continue;
        };
        let lines = now.lines.iter().map(|l| &l.strand);
        let got: Vec<(&str, &str)> = lines
            .map(|s| (s.project.as_str(), s.name.as_str()))
            .collect();
        assert_eq!(got, shown, "{today} {events:?}");
        // Every state and every hint is shown or counted, each as its kind.
        let hint = |why: Matters| why == Matters::Unconfirmed;
        let count = |of_hint: bool| {
            let shown = now.lines.iter().filter(|l| hint(l.why) == of_hint).count();
            let rest = now.not_shown.iter().filter(|n| hint(n.0) == of_hint);
            shown + rest.map(|n| n.1).sum::<usize>()
        };
        let states = all.iter().filter(|m| m.live && !m.only_night).count();
        assert_eq!(
            (now.live, count(false), count(true)),
            (live, states, want_hints),
            "{today} {events:?}"
        );
    }
}
