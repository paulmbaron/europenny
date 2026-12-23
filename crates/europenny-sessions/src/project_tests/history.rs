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

const NAMES: [&str; 2] = ["spec", "training"];
const SESSIONS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Say {
    Open,
    OpenTo,
    OpenAgreed,
    Agreed,
    Target,
    End,
    Undo,
    Touch,
    Wait,
    Clear,
}
use Say::*;

const KINDS: [Say; 12] = [
    Open, OpenTo, OpenAgreed, Agreed, Agreed, Target, End, End, Undo, Touch, Wait, Clear,
];

/// A message on day `t` of the chat `s`: a line for some of the strands.
#[derive(Clone, Debug)]
struct Event {
    t: usize,
    s: usize,
    lines: Vec<(usize, Say)>,
    night: bool,
}

/// One strand by the rules: what is live, meant for someone, has a day.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
    live: bool,
    open: Option<String>,
    to: Option<String>,
    waits: Option<String>,
    due: Option<String>,
    firm: bool,
}

impl Model {
    /// Nothing an unattended run may touch.
    fn promise(&self) -> bool {
        !self.live || self.to.is_some() || self.firm
    }

    fn say(&mut self, t: usize, k: Say) {
        let opens = matches!(k, Open | OpenTo | OpenAgreed);
        let agreed = matches!(k, OpenAgreed | Agreed);
        if (opens || agreed) && !self.live {
            *self = Model {
                live: true,
                open: self.open.take(),
                ..Model::default()
            };
        }
        if opens {
            self.open = Some(format!("open {t}"));
        }
        if agreed {
            (self.due, self.firm) = (Some(date_of(t)), true);
        }
        match k {
            OpenTo => self.to = Some(format!("P{t}")),
            Target if !self.firm => self.due = Some(date_of(t)),
            End => self.live = false,
            Undo => self.live = true,
            Wait => self.waits = Some(format!("W{t}")),
            Clear => (self.due, self.firm, self.to, self.waits) = (None, false, None, None),
            _ => {}
        }
    }
}

fn date_of(t: usize) -> String {
    format!("2027-02-{:02}", t + 1)
}

fn words(t: usize) -> String {
    format!("Statement number {t} of the person about the matter.")
}

/// The strands after `said`, whatever the order it is given in.
fn model(said: &[Event]) -> [Model; 2] {
    let mut said: Vec<&Event> = said.iter().collect();
    said.sort_by_key(|e| e.t);
    let mut out = [Model::default(), Model::default()];
    for e in said {
        for (n, k) in &e.lines {
            out[*n].say(e.t, *k);
        }
    }
    out
}

/// A strand as the model reads it.
fn read(s: Option<&Strand>) -> Model {
    s.map_or(Model::default(), |s| Model {
        live: s.is_live(),
        open: s.open.clone(),
        to: s.to.clone(),
        waits: s.waits_for.clone(),
        due: s.due.clone(),
        firm: s.due_is.is_firm(),
    })
}

/// The fields of a line of kind `k` said on day `t`.
fn fields(name: &str, t: usize, k: Say) -> Value {
    let mut l = json!({"area": AREA, "strand": name, "done": format!("did {t}")});
    let mut set = |f: &str, v: Value| l[f] = v;
    if matches!(k, Open | OpenTo | OpenAgreed) {
        set("open", json!(format!("open {t}")));
    }
    if matches!(k, Agreed | OpenAgreed) {
        set("due", json!(date_of(t)));
        set("due_is", json!("agreed"));
        set("quote", json!(words(t)));
    }
    match k {
        OpenTo => set("to", json!(format!("P{t}"))),
        Target => set("due", json!(date_of(t))),
        End => {
            set("ended", json!(true));
            set("quote", json!(words(t)));
        }
        Undo => set("ended", json!(false)),
        Wait => set("waits_for", json!(format!("W{t}"))),
        Clear => {
            for f in ["due", "to", "waits_for"] {
                set(f, json!(""));
            }
        }
        _ => {}
    }
    l
}

/// The first message opens both strands.
fn history(r: &mut Rng, len: usize) -> Vec<Event> {
    let first = [Open, OpenTo, OpenAgreed];
    (0..len)
        .map(|t| {
            let lines = match t {
                0 => vec![(0, first[r.below(3)]), (1, first[r.below(3)])],
                _ => {
                    let n = r.below(3);
                    let of = |i: usize| n == 2 || n == i;
                    (0..2)
                        .filter(|i| of(*i))
                        .map(|i| (i, KINDS[r.below(KINDS.len())]))
                        .collect()
                }
            };
            Event {
                t,
                s: if t == 0 { 0 } else { r.below(SESSIONS) },
                lines,
                night: t > 0 && r.below(4) == 0,
            }
        })
        .collect()
}

/// `events` in an order that keeps that of each chat; the first one, which
/// opens the strands, stays first.
fn shuffled(r: &mut Rng, events: &[Event]) -> Vec<Event> {
    let mut left = events[1..].to_vec();
    let mut out = vec![events[0].clone()];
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
            let mut l = fields(NAMES[*n], e.t, *k);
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
        self.w
            .send(d, NOW, if e.night { By::Unattended } else { By::Full })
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

    fn state(&self) -> [Model; 2] {
        let c = project_card(&self.w.data, "birch").unwrap();
        let all: Vec<Strand> = c.strands.into_iter().chain(c.ended_strands).collect();
        NAMES.map(|n| read(all.iter().find(|s| s.name == n)))
    }
}

/// One history: noted in a shuffled order, one chat read again in between,
/// its last message taken back at the end.
fn run(r: &mut Rng) {
    let len = 4 + r.below(6);
    let events = history(r, len);
    let c = Chats::new(&events);
    let mut said: Vec<Event> = Vec::new();
    let order = shuffled(r, &events);
    let again = r.below(order.len());
    for (i, e) in order.iter().enumerate() {
        let shown = || format!("{:?}\nthen {e:?}", said);
        let was = c.state();
        let mut e = e.clone();
        if e.night {
            // On a promise and an ended strand only what was done goes in;
            // no strand is ended or opened again by hand.
            let bad = |(n, k): &(usize, Say)| {
                matches!(k, End | Undo | Clear) || *k != Touch && was[*n].promise()
            };
            if e.lines.iter().any(bad) {
                assert!(c.note(&e).is_err(), "{}", shown());
                assert_eq!(c.state(), was, "{}", shown());
                for l in &mut e.lines {
                    if bad(l) {
                        l.1 = Touch;
                    }
                }
            }
        }
        let out = c.note(&e).unwrap_or_else(|x| panic!("{x}\n{}", shown()));
        let shown = format!("{:?}\nthen {e:?}", said);
        said.push(e.clone());
        let now = c.state();
        assert_eq!(now, model(&said), "{shown}");
        let told = out.strands.join("\n");
        for (was, now) in was.iter().zip(&now).filter(|(w, _)| w.live) {
            if e.night && was.promise() {
                assert_eq!(was, now, "{shown}");
            }
            let day = was.due.as_ref().filter(|_| was.firm);
            let day = day.filter(|_| !now.firm || now.due != was.due);
            for gone in [day, was.to.as_ref().filter(|_| now.to != was.to)] {
                assert!(gone.is_none_or(|g| told.contains(g)), "{told}\n{shown}");
            }
            let promised = was.firm || was.to.is_some();
            assert!(
                now.live || !promised || told.contains(" ended: "),
                "{shown}"
            );
        }
        if i == again {
            c.reread(e.s, &said, false);
            assert_eq!(c.state(), now, "read again\n{shown}");
        }
    }
    // Only a day that binds is ever late.
    let june = europenny_facts::parse_iso_date("2027-06-01").unwrap();
    let view = projects_view(&c.w.data, false, june).unwrap();
    let late = view.now.map_or(0, |n| {
        n.lines.iter().filter(|l| l.why == Matters::Overdue).count()
    });
    let firm = c.state().iter().filter(|m| m.live && m.firm).count();
    assert_eq!(late, firm, "{said:?}");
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
        assert_eq!(c.state(), model(&said), "without {gone}\n{said:?}");
        c.reread(s, &said, true);
        assert_eq!(
            c.state(),
            model(&said),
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
                for _ in 0..5 {
                    run(&mut r);
                }
            });
        }
    });
}

/// The fold alone, on many more histories: the notes in any order, with any
/// time of noting, also with two chats at one time, give one state.
#[test]
fn notes_in_any_order_give_one_state() {
    let mut r = Rng(4242);
    for _ in 0..2_000 {
        let len = 2 + r.below(12);
        let events = history(&mut r, len);
        let note = |e: &Event, at: usize, noted: usize| {
            let v = json!({"session": format!("s-{}", e.s), "transcript": "/t/x.jsonl", "stamp": "1:0",
                "format": "origin", "ended": NOW, "noted": format!("2026-12-20T10:{noted:02}:00Z"), "nothing": false});
            let mut n: SessionNote = serde_json::from_value(v).unwrap();
            for (i, k) in &e.lines {
                let mut l = fields(NAMES[*i], e.t, *k);
                l["at"] = json!(format!("2026-12-{:02}T09:00:00.000Z", at + 1));
                l["position"] = json!(e.t + 1);
                n.log.push(serde_json::from_value(l).unwrap());
            }
            n
        };
        let state = |notes: &[SessionNote]| {
            let all = strands(notes);
            NAMES.map(|n| read(all.iter().find(|s| s.name == n)))
        };
        let plain: Vec<SessionNote> = events.iter().map(|e| note(e, e.t, 0)).collect();
        assert_eq!(state(&plain), model(&events), "{events:?}");
        // Days 2 and 3 fall together, and so on.
        let mut ones: Option<[Model; 2]> = None;
        for _ in 0..3 {
            let order = shuffled(&mut r, &events);
            let notes: Vec<SessionNote> = order
                .iter()
                .enumerate()
                .map(|(i, e)| note(e, e.t.div_ceil(2), i))
                .collect();
            let s = state(&notes);
            assert_eq!(*ones.get_or_insert_with(|| s.clone()), s, "{events:?}");
        }
    }
}
