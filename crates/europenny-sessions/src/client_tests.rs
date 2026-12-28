//! Codex chats through the same path as any other: found by a sweep,
//! archived, digested, quoted. The client's folder is a temporary one.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::packed::tests::pack;
use crate::transcript::codex_tests::{
    THREAD, agent, desktop_head, desktop_turn, desktop_user, head, user,
};
use crate::*;

const FOUND: &str = "2026-12-20T09:00:00.000Z";
const LATER: &str = "2026-12-20T12:00:00.000Z";

/// Only these client folders are known.
pub(crate) fn outside(homes: ClientHomes) -> Outside {
    Outside {
        homes,
        ..Outside::default()
    }
}

struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    codex: PathBuf,
}

impl World {
    /// With Codex found at [`FOUND`].
    fn found() -> World {
        let w = World::new();
        w.sweep(FOUND);
        w
    }

    fn codex_root(&self) -> String {
        let r = self.codex.join("sessions");
        r.to_string_lossy().replace('\\', "/")
    }

    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let (data, codex) = (tmp.path().join("data"), tmp.path().join("codex"));
        ensure_data_dir(&data).unwrap();
        std::fs::create_dir_all(codex.join("sessions/2026/12/20")).unwrap();
        World {
            _tmp: tmp,
            data,
            codex,
        }
    }

    fn name(id: &str) -> String {
        format!("rollout-2026-12-20T09-00-00-{id}.jsonl")
    }

    fn put(&self, id: &str, lines: &[String]) -> PathBuf {
        let p = self.codex.join("sessions/2026/12/20").join(Self::name(id));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    fn sweep(&self, now: &str) -> SweepReport {
        let homes = ClientHomes::none().with(Client::Codex, &self.codex);
        sweep_with(&self.data, now, false, &outside(homes), &mut || {}).unwrap()
    }

    /// Pack a transcript as Codex does: the same time, the plain file gone.
    fn pack(&self, p: &Path) -> PathBuf {
        let time = std::fs::metadata(p).unwrap().modified().unwrap();
        let z = PathBuf::from(p.to_string_lossy().into_owned() + ".zst");
        std::fs::write(&z, pack(&std::fs::read(p).unwrap())).unwrap();
        let f = std::fs::File::options().write(true).open(&z).unwrap();
        f.set_modified(time).unwrap();
        std::fs::remove_file(p).unwrap();
        z
    }

    fn settings(&self, text: &str) {
        std::fs::write(self.data.join("_europenny/europenny.toml"), text).unwrap();
    }

    fn entry(&self, id: &str) -> Option<QueueEntry> {
        read_queue(&self.data)
            .unwrap()
            .entries
            .into_iter()
            .find(|e| e.session_id == id)
    }

    fn digest(&self, id: &str) -> Result<SessionDigest, SessionError> {
        session_digest(&self.data, id, DigestRequest::default())
    }

    /// A note of [`THREAD`] with one decision.
    fn note(
        &self,
        stamp: &str,
        position: usize,
        quote: &str,
        reread: bool,
    ) -> Result<NoteOutcome, SessionError> {
        let d = json!({"session": THREAD, "stamp": stamp, "reread": reread,
            "resolutions": [{"area": "auto", "kind": "decision", "topic": "car",
                "text": "The person decided about the car.", "quote": quote,
                "position": position}]});
        note_session(
            &europenny_intake::IntakeConfig::new(&self.data),
            &serde_json::from_value(d).unwrap(),
            LATER,
            By::Full,
        )
    }
}

fn set_time(p: &Path, t: &str) {
    let t: std::time::SystemTime = chrono::DateTime::parse_from_rfc3339(t).unwrap().into();
    std::fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

/// A chat with one message before Codex was found and one after.
fn chat(id: &str) -> Vec<String> {
    vec![
        head("2026-12-20T08:00:00.000Z", id, json!({})),
        user("2026-12-20T08:00:01.000Z", id, "The old plan is off."),
        user("2026-12-20T10:00:00.000Z", id, "We sell the boat in May."),
        agent("2026-12-20T10:00:05.000Z", id, "Noted."),
    ]
}

#[test]
fn a_codex_chat_is_found_archived_and_read_from_when_it_was_found() {
    let w = World::new();
    let old = w.put(
        "0199a1b2-0000-7000-8000-0000000000aa",
        &chat("0199a1b2-0000-7000-8000-0000000000aa"),
    );
    set_time(&old, "2026-12-19T09:00:00Z");
    // A dry run says so and remembers nothing.
    let homes = ClientHomes::none().with(Client::Codex, &w.codex);
    let dry = sweep_with(&w.data, FOUND, true, &outside(homes), &mut || {}).unwrap();
    assert_eq!(dry.found, ["Codex"]);
    assert!(!w.data.join(CLIENTS_FILE).exists());
    let rep = w.sweep(FOUND);
    assert_eq!((rep.found.len(), rep.added, rep.before_learned), (1, 0, 1));
    assert!(rep.render_text().contains("found Codex chats"));
    let p = w.put(THREAD, &chat(THREAD));
    set_time(&p, "2026-12-20T10:00:05Z");
    let rep = w.sweep(LATER);
    assert_eq!(
        (rep.found.len(), rep.added, rep.archive.sessions),
        (0, 1, 1)
    );
    // What its turns worked on is kept from the start: no second reading.
    let work = chat_work(&w.data, &mut ChatCache::default(), u64::MAX).unwrap();
    assert_eq!((work.to_reread, work.only_written), (0, 0));
    assert_eq!((rep.archive.reread, rep.archive.reread_left), (0, 0));
    let d = w.digest(THREAD).unwrap();
    assert_eq!(
        (d.client, d.typed, d.before_boundary),
        (Client::Codex, 1, 1)
    );
    assert!(
        d.render_text().contains("(Codex, new)"),
        "{}",
        d.render_text()
    );
    assert_eq!(d.turns[0].text, "We sell the boat in May.");
    let a = std::fs::read_to_string(archive_path(&w.data, THREAD)).unwrap();
    assert!(
        a.contains("We sell the boat") && !a.contains("old plan"),
        "{a}"
    );
    // The next chat goes on in the same file: read from the archive's end.
    let mut more = chat(THREAD);
    more.push(user("2026-12-20T11:00:00.000Z", THREAD, "Not under 4000."));
    set_time(&w.put(THREAD, &more), "2026-12-20T11:00:00Z");
    let rep = w.sweep(LATER);
    assert_eq!((rep.archive.messages, rep.archive.stretches), (1, 0));
    let kept = read_archive(&w.data, THREAD).unwrap().unwrap();
    let folders: Vec<_> = kept
        .latest()
        .unwrap()
        .messages
        .iter()
        .map(|m| m.folders.clone())
        .collect();
    assert_eq!(folders, [["/w/boat"], ["/w/boat"]]);
    // Without the client's folder known to the caller, it is still read.
    assert_eq!(sweep(&w.data, LATER, false).unwrap().listed, 1);
}

#[test]
fn a_chat_codex_moves_or_packs_stays_the_same_chat() {
    let w = World::found();
    let p = w.put(THREAD, &chat(THREAD));
    set_time(&p, "2026-12-20T10:00:05Z");
    w.sweep(LATER);
    let away = w.codex.join("archived_sessions");
    std::fs::create_dir(&away).unwrap();
    let moved = away.join(World::name(THREAD));
    std::fs::rename(&p, &moved).unwrap();
    let rep = w.sweep(LATER);
    assert_eq!((rep.added, rep.gone), (0, 0));
    assert_eq!(w.entry(THREAD).unwrap().transcript, moved.to_string_lossy());
    // Packed: the same chat, with nothing new to do.
    let before = w.entry(THREAD).unwrap();
    let kept = std::fs::read(archive_path(&w.data, THREAD)).unwrap();
    let packed = w.pack(&moved);
    // Before the next sweep the queue names the old file.
    let d = w.digest(THREAD).unwrap();
    assert_eq!((d.typed, d.from_archive.is_none()), (1, true));
    let rep = w.sweep(LATER);
    assert_eq!(
        (rep.added, rep.back_to_new, rep.archive.sessions),
        (0, 0, 0)
    );
    let e = w.entry(THREAD).unwrap();
    assert_eq!(e.transcript, packed.to_string_lossy());
    assert_eq!((&e.stamp, &e.state), (&before.stamp, &before.state));
    assert_eq!(std::fs::read(archive_path(&w.data, THREAD)).unwrap(), kept);
    assert_eq!(w.digest(THREAD).unwrap().stamp, d.stamp);
    // The client unpacks it and goes on: the archive goes on too.
    let mut more = chat(THREAD);
    more.push(user("2026-12-20T11:00:00.000Z", THREAD, "Not under 4000."));
    std::fs::remove_file(&packed).unwrap();
    std::fs::write(&moved, more.join("\n") + "\n").unwrap();
    let rep = w.sweep(LATER);
    assert_eq!((rep.archive.messages, rep.archive.stretches), (1, 0));
    // And packed with what was typed since the last sweep.
    more.push(user("2026-12-20T11:30:00.000Z", THREAD, "Cash only."));
    std::fs::write(&moved, more.join("\n") + "\n").unwrap();
    w.pack(&moved);
    let work = chat_work(&w.data, &mut ChatCache::default(), u64::MAX).unwrap();
    assert!(work.turns.iter().any(|m| m.text == "Cash only."));
    let rep = w.sweep(LATER);
    assert_eq!((rep.archive.messages, rep.archive.stretches), (1, 0));
}

#[test]
fn a_chat_first_seen_packed_is_read_by_the_same_boundary() {
    let old = "0199a1b2-0000-7000-8000-0000000000bb";
    let put = |w: &World| {
        for (id, t) in [
            (THREAD, "2026-12-20T10:00:05Z"),
            (old, "2026-12-19T10:00:00Z"),
        ] {
            let p = w.put(id, &chat(id));
            set_time(&p, t);
            w.pack(&p);
        }
    };
    let w = World::found();
    put(&w);
    let rep = w.sweep(LATER);
    assert_eq!(
        (rep.added, rep.before_learned, rep.archive.messages),
        (1, 1, 1)
    );
    let d = w.digest(THREAD).unwrap();
    assert_eq!((d.typed, d.before_boundary), (1, 1));
    // Its folder named: whole.
    let w = World::new();
    put(&w);
    w.settings(&format!("[sessions]\nroots = [\"{}\"]\n", w.codex_root()));
    assert_eq!(w.sweep(FOUND).added, 2);
    assert_eq!(w.digest(old).unwrap().typed, 2);
    // Both forms there: one chat, the plain file.
    let p = w.codex.join("sessions/2026/12/20").join(World::name(old));
    std::fs::write(&p, chat(old).join("\n") + "\n").unwrap();
    assert_eq!(w.sweep(LATER).listed, 2);
    assert_eq!(Path::new(&w.entry(old).unwrap().transcript), p);
    // One that cannot be unpacked is said.
    let bad = "0199a1b2-0000-7000-8000-0000000000cc";
    let z = PathBuf::from(w.put(bad, &[]).to_string_lossy().into_owned() + ".zst");
    std::fs::write(&z, "nothing packed").unwrap();
    std::fs::remove_file(z.with_extension("")).unwrap();
    assert_eq!(w.sweep(LATER).unreadable, 1);
    assert!(w.entry(bad).unwrap().reason.unwrap().contains("unpacked"));
}

#[test]
fn a_chat_of_which_nothing_is_taken_is_loud_until_it_is_understood() {
    let w = World::found();
    let lines = |trigger: &str| {
        let at = "2026-12-20T10:00:00.000Z";
        vec![
            desktop_head(at, THREAD),
            desktop_turn(at, trigger, json!(null), json!(null)),
            desktop_user(at, THREAD, "Sell the boat."),
        ]
    };
    w.put(THREAD, &lines("voice_pad"));
    for _ in 0..2 {
        let rep = w.sweep(LATER);
        assert_eq!((rep.unreadable, rep.archive.sessions), (1, 0));
        assert!(
            rep.render_text().contains("`voice_pad`"),
            "{}",
            rep.render_text()
        );
        assert!(
            w.entry(THREAD)
                .unwrap()
                .reason
                .unwrap()
                .contains("`voice_pad`")
        );
        assert!(!archive_path(&w.data, THREAD).exists());
    }
    let e = w.digest(THREAD).unwrap_err().to_string();
    assert!(e.contains("`voice_pad`"), "{e}");
    // Understood now (as by a newer version): read by the next sweep.
    w.put(THREAD, &lines("composer"));
    let rep = w.sweep(LATER);
    assert_eq!((rep.unreadable, rep.archive.messages), (0, 1));
    // One turn of several: read, and the digest names the others.
    let mut more = lines("composer");
    more.extend(lines("voice_pad").split_off(1));
    w.put(THREAD, &more);
    let d = w.digest(THREAD).unwrap();
    assert_eq!(d.typed, 1);
    assert!(
        d.render_text().contains("1 by `voice_pad`"),
        "{}",
        d.render_text()
    );
}

#[test]
fn a_subagents_thread_is_registered_once_and_never_read() {
    let w = World::found();
    w.put(
        THREAD,
        &[
            head(
                "2026-12-20T10:00:00.000Z",
                THREAD,
                json!({"source": {"subagent": "review"}}),
            ),
            user("2026-12-20T10:00:00.000Z", THREAD, "Sell the boat."),
        ],
    );
    let rep = w.sweep(LATER);
    assert_eq!(
        (rep.not_the_persons, rep.unread, rep.archive.sessions),
        (1, 0, 0)
    );
    assert_eq!(w.entry(THREAD).unwrap().state, State::Own);
    let e = w.digest(THREAD).unwrap_err().to_string();
    assert!(e.contains("subagent"), "{e}");
    assert_eq!(w.sweep(LATER).not_the_persons, 0);
    // An empty file waits, unregistered.
    let empty = "0199a1b2-0000-7000-8000-0000000000cc";
    w.put(empty, &[]);
    std::fs::write(
        w.codex.join("sessions/2026/12/20").join(World::name(empty)),
        "",
    )
    .unwrap();
    let unregistered = |w: &World| {
        chat_work(&w.data, &mut ChatCache::default(), u64::MAX)
            .unwrap()
            .unregistered
    };
    assert_eq!(w.sweep(LATER).empty, 1);
    assert!(w.entry(empty).is_none());
    assert_eq!(unregistered(&w), 0);
    // Typed into since: said until a sweep has it.
    set_time(&w.put(empty, &chat(empty)), "2026-12-20T10:00:05Z");
    assert_eq!(unregistered(&w), 1);
    w.sweep(LATER);
    assert_eq!(unregistered(&w), 0);
}

#[test]
fn a_client_left_out_is_out_everywhere() {
    // Left out from the start: not looked for.
    let w = World::new();
    w.put(THREAD, &chat(THREAD));
    w.settings("[sessions]\nleave_out = [\"codex\"]\n");
    let rep = w.sweep(FOUND);
    assert_eq!((rep.found.len(), rep.listed), (0, 0));
    assert!(coverage(&w.data).unwrap().notes.is_empty());
    // Copied first, left out later.
    let w = World::found();
    w.put(THREAD, &chat(THREAD));
    w.sweep(LATER);
    let searched = |w: &World| archived_chats(&w.data).unwrap().messages().count();
    assert_eq!(searched(&w), 1);
    w.settings("[sessions]\nleave_out = [\"codex\"]\n");
    let mut more = chat(THREAD);
    more.push(user("2026-12-20T13:00:00.000Z", THREAD, "Typed while out."));
    w.put(THREAD, &more);
    let out = |w: &World, why: &str| {
        let v = queue_view(&w.data).unwrap();
        assert!(v.entries.is_empty() && v.find(THREAD).is_none());
        let c = coverage(&w.data).unwrap();
        assert_eq!((c.registered, c.unread), (0, 0));
        assert_eq!(searched(w), 0);
        let e = w.digest(THREAD).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        let e = register_from_roots(&w.data, THREAD, LATER).unwrap_err();
        assert!(e.to_string().contains(why), "{e}");
        let work = chat_work(&w.data, &mut ChatCache::default(), u64::MAX).unwrap();
        assert_eq!((work.turns.len(), work.unregistered), (0, 0));
    };
    out(&w, "leave_out");
    let rep = w.sweep("2026-12-20T14:00:00.000Z");
    assert_eq!((rep.listed, rep.archive.sessions, rep.unread), (0, 0, 0));
    // Taken back in: read again.
    w.settings("");
    w.sweep("2026-12-20T15:00:00.000Z");
    assert_eq!(w.digest(THREAD).unwrap().typed, 2);
}

/// Left out, a packed chat is not opened, whatever the tool does: not
/// where it was, not at its other name, not in a listing.
#[test]
fn a_packed_chat_of_a_client_left_out_is_not_opened() {
    const NEW: &str = "0199a1b2-0000-7000-8000-0000000000ab";
    let w = World::found();
    let p = w.put(THREAD, &chat(THREAD));
    w.sweep(LATER);
    let stored = w.entry(THREAD).unwrap();
    // Packed since, and one no sweep has seen; the folder is a root too.
    let z = w.pack(&p);
    let unseen = w.pack(&w.put(NEW, &chat(NEW)));
    w.settings(&format!(
        "[sessions]\nleave_out = [\"codex\"]\nroots = [\"{}\"]\n",
        w.codex_root()
    ));
    assert!(queue_view(&w.data).unwrap().entries.is_empty());
    assert_eq!(crate::packed::tests::opened(&z), 0);
    assert_eq!(coverage(&w.data).unwrap().registered, 0);
    assert!(w.digest(THREAD).is_err());
    assert!(register_from_roots(&w.data, THREAD, LATER).is_err());
    assert!(register_from_roots(&w.data, NEW, LATER).unwrap().is_none());
    let rep = w.sweep("2026-12-20T14:00:00.000Z");
    assert_eq!((rep.listed, rep.added), (0, 0));
    // Settings that cannot be read leave it closed too.
    w.settings("[sessions\n");
    assert!(queue_view(&w.data).unwrap().entries.is_empty());
    for f in [&z, &unseen] {
        assert_eq!(crate::packed::tests::opened(f), 0, "{}", f.display());
    }
    assert_eq!(w.entry(THREAD).unwrap(), stored);
    // Taken back in: read at its other name.
    w.settings("");
    w.sweep("2026-12-20T15:00:00.000Z");
    assert!(crate::packed::tests::opened(&z) > 0);
    assert_eq!(PathBuf::from(w.entry(THREAD).unwrap().transcript), z);
    assert_eq!(w.digest(THREAD).unwrap().typed, 1);
}

#[test]
fn settings_that_cannot_be_read_open_nothing() {
    let w = World::found();
    w.put(THREAD, &chat(THREAD));
    w.sweep(LATER);
    for bad in [
        "[sessions]\nleave_out = [\"kodex\"]\n",
        "[sessions]\nleave_out = \"codex\"\n",
        "[sessions\n",
    ] {
        w.settings(bad);
        let homes = ClientHomes::none().with(Client::Codex, &w.codex);
        let r = sweep_with(&w.data, LATER, false, &outside(homes), &mut || {});
        assert!(r.is_err());
        assert!(w.digest(THREAD).is_err());
        assert!(archived_chats(&w.data).unwrap().messages().next().is_none());
        let work = chat_work(&w.data, &mut ChatCache::default(), u64::MAX).unwrap();
        assert!(work.turns.is_empty());
        let lines = coverage(&w.data).unwrap().lines();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("until the settings can be read")),
            "{lines:?}"
        );
    }
    let e = sessions_config(&w.data)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(!e.is_empty());
    w.settings("");
    w.sweep(LATER);
    assert_eq!(w.digest(THREAD).unwrap().typed, 1);
    assert!(coverage(&w.data).unwrap().notes.is_empty());
}

#[test]
fn whether_a_chat_is_open_is_decided_on_strings() {
    let at = |n: &str| {
        let d = if cfg!(windows) { "C:/none" } else { "/none" };
        format!("{d}/{n}")
    };
    let codex = at(&format!("c/sessions/{}", World::name(THREAD)));
    let claude = at("p/x/s-1.jsonl");
    let mut c = SessionsConfig::default();
    assert!(closed(Err("why"), &codex).unwrap().contains("why"));
    assert!(closed(Err("why"), &claude).is_none());
    assert!(closed(Ok(&c), &codex).is_none());
    assert!(closed(Ok(&c), &claude).is_none());
    c.leave_out = vec!["codex".into(), "claude-code".into()];
    assert!(closed(Ok(&c), &codex).unwrap().contains("leave_out"));
    assert!(closed(Ok(&c), &claude).is_some());
}

#[test]
fn a_folder_the_person_names_is_read_whole() {
    let w = World::new();
    set_time(&w.put(THREAD, &chat(THREAD)), "2026-12-19T10:00:00Z");
    w.settings(&format!("[sessions]\nroots = [\"{}\"]\n", w.codex_root()));
    assert_eq!(w.sweep(FOUND).added, 1);
    let d = w.digest(THREAD).unwrap();
    assert_eq!((d.typed, d.before_boundary), (2, 0));
    // Other roots named: Codex is read beside them, from when it was found.
    let w = World::new();
    std::fs::create_dir(w.data.join("p")).unwrap();
    let other = w.data.join("p").to_string_lossy().replace('\\', "/");
    w.settings(&format!("[sessions]\nroots = [\"{other}\"]\n"));
    w.put(THREAD, &chat(THREAD));
    w.sweep(FOUND);
    assert_eq!(w.digest(THREAD).unwrap().before_boundary, 1);
}

#[test]
fn a_damaged_record_of_clients_reads_nothing_new_and_says_so() {
    let w = World::found();
    std::fs::write(w.data.join(CLIENTS_FILE), "{").unwrap();
    w.put(THREAD, &chat(THREAD));
    let rep = w.sweep(LATER);
    assert_eq!(rep.added, 0);
    assert!(
        rep.warnings.iter().any(|x| x.contains("remove it")),
        "{:?}",
        rep.warnings
    );
    // Said without a sweep too.
    let c = coverage(&w.data).unwrap();
    assert!(c.lines().iter().any(|l| l.contains("remove it")));
    std::fs::remove_file(w.data.join(CLIENTS_FILE)).unwrap();
    assert_eq!(w.sweep(LATER).found.len(), 1);
}

#[test]
fn what_cannot_be_read_is_in_the_coverage() {
    let w = World::found();
    let z = PathBuf::from(w.put(THREAD, &[]).to_string_lossy().into_owned() + ".zst");
    std::fs::write(&z, "nothing packed").unwrap();
    std::fs::remove_file(z.with_extension("")).unwrap();
    w.sweep(LATER);
    let c = coverage(&w.data).unwrap();
    assert!(
        c.notes
            .iter()
            .any(|l| l.contains("1 chat(s) cannot be read")),
        "{:?}",
        c.notes
    );
}

#[test]
fn what_the_person_took_back_keeps_its_place_without_words() {
    let w = World::found();
    let back = |n: u64| {
        crate::transcript::codex_tests::row(
            "2026-12-20T10:30:00.000Z",
            "event_msg",
            json!({"type": "thread_rolled_back", "num_turns": n}),
        )
    };
    let mut lines = chat(THREAD);
    lines.push(back(1));
    lines.push(user(
        "2026-12-20T11:00:00.000Z",
        THREAD,
        "We keep the boat after all.",
    ));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    let d = w.digest(THREAD).unwrap();
    assert!(d.render_text().contains("1 messages were taken back"));
    let t = read_transcript_file(
        Path::new(&w.entry(THREAD).unwrap().transcript),
        u64::MAX,
        Some(THREAD),
    )
    .unwrap();
    let quote = |p: usize, q: &str| t.message(p).unwrap().check_quote(q);
    assert_eq!(quote(2, "We sell the boat in May."), QuoteCheck::NotFound);
    assert_eq!(quote(3, "We keep the boat after all."), QuoteCheck::Whole);
    assert_eq!(quote(1, "The old plan is off."), QuoteCheck::Whole);
    // More than there is: all of them.
    lines.push(back(99));
    let p = w.put(THREAD, &lines);
    let t = read_transcript_file(&p, u64::MAX, Some(THREAD)).unwrap();
    assert!(t.messages.iter().all(|m| m.own_chars() == 0));
    assert_eq!((t.messages.len(), t.stats.taken_back), (3, 3));
}

#[test]
fn a_decision_typed_in_codex_is_noted_with_its_quote() {
    let w = World::found();
    std::fs::create_dir_all(w.data.join("auto/akten")).unwrap();
    w.put(THREAD, &chat(THREAD));
    w.sweep(LATER);
    let d = w.digest(THREAD).unwrap();
    // The checks of a note go by this transcript.
    let t = read_transcript_file(
        Path::new(&w.entry(THREAD).unwrap().transcript),
        u64::MAX,
        Some(THREAD),
    )
    .unwrap();
    assert_eq!(t.stamp(), d.stamp);
    let m = t.message(d.turns[0].position).unwrap();
    assert_eq!(m.check_quote("We sell the boat in May."), QuoteCheck::Whole);
    assert_eq!(m.check_quote("Noted."), QuoteCheck::NotFound);
}

/// A chat is live while the client writes to it, also when the assistant
/// has worked for hours without a word: then a short question after a
/// statement is the session's to judge. Read back from the archive only the
/// typed messages tell.
#[test]
fn a_codex_chat_at_work_is_live() {
    use crate::transcript::codex_tests::row;
    let quote = "We sell the boat in May.";
    let at = "2026-12-20T11:57:00.000Z";
    let done = |item: serde_json::Value| {
        let p =
            json!({"type": "item_completed", "thread_id": THREAD, "turn_id": "t", "item": item});
        row(at, "event_msg", p)
    };
    let call = json!({"type": "function_call", "name": "shell", "arguments": "{}", "call_id": "c"});
    let work = [
        row(at, "response_item", call),
        done(json!({"type": "CommandExecution", "command": ["ls"], "cwd": "/w/boat"})),
        done(json!({"type": "McpToolCall", "server": "s", "tool": "t"})),
        row(
            at,
            "event_msg",
            json!({"type": "patch_apply_end", "success": true, "changes": {}}),
        ),
        row(
            at,
            "event_msg",
            json!({"type": "mcp_tool_call_end", "invocation": {"server": "s", "tool": "t"}}),
        ),
    ];
    let mut cases: Vec<(Option<&String>, &str, RecordState)> = work
        .iter()
        .map(|l| (Some(l), "2026-12-20T10:00:00.000Z", RecordState::Current))
        .collect();
    cases.push((None, "2026-12-20T10:00:00.000Z", RecordState::Proposed));
    cases.push((None, "2026-12-20T11:56:00.000Z", RecordState::Current));
    for gone in [false, true] {
        for (line, typed, state) in &cases {
            let w = World::found();
            std::fs::create_dir_all(w.data.join("auto")).unwrap();
            let mut lines = vec![
                head("2026-12-20T09:30:00.000Z", THREAD, json!({})),
                user(typed, THREAD, &format!("{quote} right?")),
            ];
            lines.extend(line.cloned());
            let p = w.put(THREAD, &lines);
            w.sweep(LATER);
            if gone {
                std::fs::remove_file(p).unwrap();
            }
            let stamp = w.digest(THREAD).unwrap().stamp;
            w.note(&stamp, 1, quote, false).unwrap();
            let want = match line {
                Some(_) if gone => RecordState::Proposed,
                _ => *state,
            };
            let r = &read_records(&w.data).unwrap()[0];
            assert_eq!(r.state, want, "{gone} {typed} {line:?}");
        }
    }
}

const CAR: &str = "I decided to sell my car.";

/// The client's line that `n` turns were taken back.
fn back(at: &str, n: u64) -> String {
    crate::transcript::codex_tests::row(
        at,
        "event_msg",
        json!({"type": "thread_rolled_back", "num_turns": n}),
    )
}

#[test]
fn words_taken_back_after_they_were_archived_are_no_evidence() {
    let w = World::found();
    // Typed, and archived by a sweep.
    let mut lines = vec![
        head("2026-12-20T10:00:00.000Z", THREAD, json!({})),
        user("2026-12-20T10:00:01.000Z", THREAD, CAR),
        agent("2026-12-20T10:00:05.000Z", THREAD, "Noted."),
    ];
    w.put(THREAD, &lines);
    w.sweep(LATER);
    let stamp = w.digest(THREAD).unwrap().stamp;
    assert_eq!(archived_chats(&w.data).unwrap().messages().count(), 1);
    // Taken back, read by a later sweep; then the transcript goes.
    lines.push(back("2026-12-20T10:30:00.000Z", 1));
    let p = w.put(THREAD, &lines);
    w.sweep(LATER);
    std::fs::remove_file(p).unwrap();
    w.sweep(LATER);
    let d = w.digest(THREAD).unwrap();
    assert!(d.from_archive.is_some());
    assert!(!d.render_text().contains("sell my car"), "{d:?}");
    let chats = archived_chats(&w.data).unwrap();
    assert!(chats.messages().all(|m| m.text.is_empty()), "{chats:?}");
    // Neither the stamp from before nor the one of now lets it be quoted.
    std::fs::create_dir_all(w.data.join("auto")).unwrap();
    for s in [&stamp, &d.stamp] {
        assert!(w.note(s, 1, CAR, false).is_err());
    }
    assert!(read_records(&w.data).unwrap().is_empty());
}

#[test]
fn a_chat_with_nothing_taken_back_is_archived_as_before() {
    let w = World::found();
    let mut lines = chat(THREAD);
    w.put(THREAD, &lines);
    w.sweep(LATER);
    lines.push(user("2026-12-20T11:00:00.000Z", THREAD, "Not under 4000."));
    lines.push(agent(
        "2026-12-20T11:00:05.000Z",
        THREAD,
        "Cash or transfer?",
    ));
    lines.push(user("2026-12-20T11:01:00.000Z", THREAD, "Cash only."));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    let text = std::fs::read_to_string(archive_path(&w.data, THREAD)).unwrap();
    let path = serde_json::to_string(&w.entry(THREAD).unwrap().transcript).unwrap();
    let kept = read_archive(&w.data, THREAD).unwrap().unwrap();
    let peak = kept.latest().unwrap().stats.buffer_peak;
    let text = text
        .replace(&path, "\"T\"")
        .replace(&format!("\"buffer_peak\":{peak}"), "\"buffer_peak\":0");
    // The bytes the archive held before it knew of turns taken back, but for
    // the version of what it keeps of a turn.
    let text = text.replace("\"work\":3", "\"work\":2");
    let (n, hash) = crate::archive::fingerprint(text.as_bytes());
    assert_eq!((n, hash.as_str()), (1636, "cc18b1ee2fed9211f241"), "{text}");
}

const BOAT: &str = "We sell the boat in May.";
const ANCHOR: &str = "The anchor goes with it.";
const PRICE: &str = "Not under 4000.";

/// Three messages of which the last two are taken back, and one typed after.
fn set_back(more: serde_json::Value) -> (Vec<String>, Vec<String>) {
    let at = |m: u32| format!("2026-12-20T10:{m:02}:00.000Z");
    let before = vec![
        head(&at(0), THREAD, more),
        user(&at(1), THREAD, BOAT),
        agent(&at(2), THREAD, "With the anchor?"),
        user(&at(3), THREAD, CAR),
        agent(&at(4), THREAD, "And the anchor?"),
        user(&at(5), THREAD, ANCHOR),
        agent(&at(6), THREAD, "Noted."),
    ];
    let after = vec![back(&at(10), 2), user(&at(11), THREAD, PRICE)];
    (before, after)
}

fn live(w: &World) -> Transcript {
    let p = w.entry(THREAD).unwrap().transcript;
    read_transcript_file(Path::new(&p), u64::MAX, Some(THREAD)).unwrap()
}

fn searched(w: &World) -> Vec<String> {
    let c = archived_chats(&w.data).unwrap();
    let words = c.messages().map(|m| m.text.clone());
    words.filter(|t| !t.is_empty()).collect()
}

/// The archive says what the live reader says, whatever else came in the
/// same read, also of a packed file and of a fork.
#[test]
fn the_archive_agrees_with_the_transcript_after_a_set_back() {
    let fork = json!({"forked_from_id": "0199a1b2-0000-7000-8000-00000000000b"});
    for (more, packed) in [(json!({}), false), (json!({}), true), (fork, false)] {
        let w = World::found();
        let (mut lines, after) = set_back(more);
        w.put(THREAD, &lines);
        w.sweep(LATER);
        assert_eq!(searched(&w), [BOAT, CAR, ANCHOR]);
        let early = w.digest(THREAD).unwrap().stamp;
        let first = std::fs::read_to_string(archive_path(&w.data, THREAD)).unwrap();
        lines.extend(after);
        let mut p = w.put(THREAD, &lines);
        // Before a sweep has it, recent work goes by it already.
        let words = |w: &World| -> Vec<String> {
            let c = chat_work(&w.data, &mut ChatCache::default(), u64::MAX).unwrap();
            let mut t: Vec<String> = c.turns.into_iter().map(|m| m.text).collect();
            t.retain(|t| !t.is_empty());
            t.sort();
            t
        };
        assert_eq!(words(&w), [PRICE, BOAT]);
        if packed {
            p = w.pack(&p);
        }
        let rep = w.sweep(LATER);
        assert_eq!((rep.archive.messages, rep.archive.stretches), (1, 0));
        assert_eq!(searched(&w), [BOAT, PRICE]);
        assert_eq!(words(&w), [PRICE, BOAT]);
        // Only added to.
        let text = std::fs::read_to_string(archive_path(&w.data, THREAD)).unwrap();
        assert!(text.starts_with(&first));
        assert_eq!(text.matches("\"kind\":\"withdrawn\"").count(), 2, "{text}");
        let t = live(&w);
        let kept = read_archive(&w.data, THREAD).unwrap().unwrap();
        assert_eq!(kept.skipped, 0);
        let kept = kept.latest().unwrap().transcript(THREAD, None);
        assert_eq!(kept.messages, t.messages);
        assert_eq!((&kept.stats, kept.stamp()), (&t.stats, t.stamp()));
        // What the new message answers is not what was said in between.
        let m = t.message(4).unwrap();
        assert_eq!(m.asked.as_deref(), Some("With the anchor?"));
        // Swept again: nothing new. Grown: the next message only.
        w.sweep(LATER);
        assert_eq!(
            std::fs::read_to_string(archive_path(&w.data, THREAD)).unwrap(),
            text
        );
        if packed {
            std::fs::remove_file(&p).unwrap();
        }
        lines.push(user("2026-12-20T10:20:00.000Z", THREAD, "Cash only."));
        let p = w.put(THREAD, &lines);
        let rep = w.sweep(LATER);
        assert_eq!((rep.archive.messages, rep.archive.stretches), (1, 0));
        // From the archive alone.
        std::fs::remove_file(p).unwrap();
        w.sweep(LATER);
        assert_eq!(searched(&w), [BOAT, PRICE, "Cash only."]);
        std::fs::create_dir_all(w.data.join("auto")).unwrap();
        let d = w.digest(THREAD).unwrap();
        assert!(d.from_archive.is_some());
        assert!(!d.render_text().contains(ANCHOR));
        for s in [&early, &d.stamp] {
            let e = w.note(s, 3, ANCHOR, false).unwrap_err().to_string();
            assert!(
                e.contains("not in the person's own words of message 3"),
                "{e}"
            );
        }
        w.note(&d.stamp, 4, PRICE, false).unwrap();
        let r = read_records(&w.data).unwrap();
        assert_eq!((r.len(), r[0].position), (1, 4));
        assert_eq!(r[0].asked.as_deref(), Some("With the anchor?"));
    }
}

/// A turn taken back leaves nothing to read; the next message does.
#[test]
fn a_chat_taken_back_whole_is_not_unread() {
    let w = World::found();
    let mut lines = vec![
        head("2026-12-20T10:00:00.000Z", THREAD, json!({})),
        user("2026-12-20T10:00:01.000Z", THREAD, CAR),
    ];
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert_eq!(w.entry(THREAD).unwrap().state, State::New);
    lines.push(back("2026-12-20T10:01:00.000Z", 1));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    let e = w.entry(THREAD).unwrap();
    assert_eq!(e.state, State::Read, "{e:?}");
    assert!(e.reason.unwrap().contains("took back"));
    lines.push(user("2026-12-20T10:02:00.000Z", THREAD, BOAT));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert_eq!(w.entry(THREAD).unwrap().state, State::New);
    // Noted, then more typed and taken back: nothing beyond the note.
    std::fs::create_dir_all(w.data.join("auto")).unwrap();
    let stamp = w.digest(THREAD).unwrap().stamp;
    w.note(&stamp, 2, BOAT, false).unwrap();
    lines.push(user("2026-12-20T10:03:00.000Z", THREAD, ANCHOR));
    lines.push(back("2026-12-20T10:04:00.000Z", 1));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert_eq!(w.entry(THREAD).unwrap().state, State::Read);
}

/// A record noted before its words were taken back stays as it is; a
/// re-read says that its chat no longer holds them, from the transcript
/// before a sweep saw it, and from the archive alone.
#[test]
fn a_record_of_words_taken_back_is_marked_by_a_re_read() {
    for from_archive in [false, true] {
        let w = World::found();
        std::fs::create_dir_all(w.data.join("auto")).unwrap();
        let (mut lines, after) = set_back(json!({}));
        w.put(THREAD, &lines);
        w.sweep(LATER);
        let stamp = w.digest(THREAD).unwrap().stamp;
        w.note(&stamp, 2, CAR, false).unwrap();
        let noted = read_records(&w.data).unwrap();
        lines.extend(after);
        let p = w.put(THREAD, &lines);
        if from_archive {
            w.sweep(LATER);
            std::fs::remove_file(p).unwrap();
            w.sweep(LATER);
        }
        assert_eq!(read_records(&w.data).unwrap(), noted);
        // The read-only digest leaves the archive alone.
        let stamp = w.digest(THREAD).unwrap().stamp;
        assert!(w.note(&stamp, 2, CAR, true).is_err());
        w.note(&stamp, 4, PRICE, true).unwrap();
        let all = read_records(&w.data).unwrap();
        let r = all.iter().find(|r| r.quote == CAR).unwrap();
        assert!(r.message_gone.is_some(), "{from_archive}: {r:?}");
        assert_eq!(r.id, noted[0].id);
        // The note itself took it into the archive.
        assert_eq!(searched(&w), [BOAT, PRICE]);
    }
}

/// A rewritten transcript starts a stretch; words taken back in it are out
/// of the earlier stretches too, others stay.
#[test]
fn words_taken_back_are_out_of_earlier_stretches() {
    let w = World::found();
    let (mut lines, after) = set_back(json!({}));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    lines[2] = agent("2026-12-20T10:02:00.000Z", THREAD, "With all of it?");
    lines.extend(after);
    w.put(THREAD, &lines);
    assert_eq!(w.sweep(LATER).archive.stretches, 1);
    assert_eq!(searched(&w), [BOAT, PRICE]);
    // An archive that read past it before it kept such lines: the words go
    // when the chat goes on.
    let p = archive_path(&w.data, THREAD);
    let text = std::fs::read_to_string(&p).unwrap();
    let old: Vec<&str> = text.lines().filter(|l| !l.contains("withdrawn")).collect();
    std::fs::write(&p, old.join("\n") + "\n").unwrap();
    assert_eq!(searched(&w), [BOAT, CAR, ANCHOR, PRICE]);
    lines.push(user("2026-12-20T10:20:00.000Z", THREAD, "Cash only."));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert_eq!(searched(&w), [BOAT, PRICE, "Cash only."]);
    // A line that names no message is counted, not fatal.
    let p = archive_path(&w.data, THREAD);
    let text = std::fs::read_to_string(p).unwrap();
    let odd = text + "{\"kind\":\"withdrawn\",\"stretch\":9,\"position\":1,\"at\":\"x\"}\n";
    assert_eq!(parse_archive(&odd, THREAD).unwrap().skipped, 1);
    // What a version says that does not know a kind of line.
    let e = parse_archive(&odd.replace("withdrawn", "later"), THREAD).unwrap_err();
    assert!(e.contains(europenny_facts::NEWER_VERSION), "{e}");
}

/// What stands before a turn taken back is not newer for it: the boundary
/// holds for what the next message answers.
#[test]
fn a_set_back_opens_nothing_before_the_boundary() {
    let w = World::found();
    let lines = [
        head("2026-12-20T08:00:00.000Z", THREAD, json!({})),
        user("2026-12-20T08:00:01.000Z", THREAD, "The old plan is off."),
        agent("2026-12-20T08:00:05.000Z", THREAD, "Sell the old mast?"),
        user("2026-12-20T10:00:00.000Z", THREAD, CAR),
        back("2026-12-20T10:01:00.000Z", 1),
        user("2026-12-20T10:02:00.000Z", THREAD, PRICE),
    ];
    let p = w.put(THREAD, &lines);
    w.sweep(LATER);
    let raw = std::fs::read_to_string(archive_path(&w.data, THREAD)).unwrap();
    assert!(raw.contains(PRICE) && !raw.contains("mast") && !raw.contains(CAR));
    std::fs::remove_file(p).unwrap();
    let d = w.digest(THREAD).unwrap().render_text();
    assert!(d.contains(PRICE) && !d.contains("mast"), "{d}");
}

/// The words recent work shows, sorted.
fn worked_on(w: &World, bytes: u64) -> Vec<String> {
    let cache = &mut ChatCache::default();
    let archive = archived_chats(&w.data).unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let c = crate::recent::chat_work_within(&w.data, cache, archive, bytes, until).unwrap();
    let mut t: Vec<String> = c.turns.into_iter().map(|m| m.text).collect();
    t.retain(|t| !t.is_empty());
    t.sort();
    t
}

/// Codex takes back turns, not messages: what was typed while it worked
/// goes with the message that started the turn.
#[test]
fn a_turn_of_two_messages_is_taken_back_whole() {
    use crate::transcript::codex_tests::started;
    let at = |m: u32| format!("2026-12-20T10:{m:02}:00.000Z");
    let w = World::found();
    let mut lines = vec![
        head(&at(0), THREAD, json!({})),
        started(&at(1), json!({})),
        user(&at(1), THREAD, BOAT),
        started(&at(3), json!({})),
        user(&at(3), THREAD, CAR),
        agent(&at(4), THREAD, "Looking for a buyer."),
    ];
    // The second message arrives after a sweep, in the middle of the turn.
    w.put(THREAD, &lines);
    w.sweep(LATER);
    lines.push(user(&at(5), THREAD, ANCHOR));
    lines.push(back(&at(10), 1));
    let p = w.put(THREAD, &lines);
    assert_eq!(worked_on(&w, u64::MAX), [BOAT]);
    // Too long to be read whole: nothing is shown that may be taken back.
    assert!(worked_on(&w, 700).is_empty());
    w.sweep(LATER);
    assert_eq!(searched(&w), [BOAT]);
    assert_eq!(worked_on(&w, u64::MAX), [BOAT]);
    let t = live(&w);
    assert_eq!((t.stats.taken_back, t.messages.len()), (2, 3));
    std::fs::remove_file(p).unwrap();
    w.sweep(LATER);
    std::fs::create_dir_all(w.data.join("auto")).unwrap();
    let d = w.digest(THREAD).unwrap();
    for (n, q) in [(2, CAR), (3, ANCHOR)] {
        assert!(w.note(&d.stamp, n, q, false).is_err());
    }
}

/// A second set back goes on from what the first one left.
#[test]
fn recent_work_follows_a_second_set_back_before_a_sweep() {
    let at = |m: u32| format!("2026-12-20T10:{m:02}:00.000Z");
    let w = World::found();
    let mut lines = vec![
        head(&at(0), THREAD, json!({})),
        user(&at(1), THREAD, BOAT),
        user(&at(2), THREAD, CAR),
        user(&at(3), THREAD, ANCHOR),
        back(&at(4), 1),
    ];
    w.put(THREAD, &lines[..4]);
    w.sweep(LATER);
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert_eq!(worked_on(&w, u64::MAX), [CAR, BOAT]);
    lines.push(back(&at(5), 1));
    w.put(THREAD, &lines);
    assert_eq!(worked_on(&w, u64::MAX), [BOAT]);
    w.sweep(LATER);
    assert_eq!(searched(&w), [BOAT]);
}

/// What counts as a turn, as Codex counts when it reads a thread again.
#[test]
fn turns_are_counted_as_codex_counts_them() {
    use crate::transcript::codex_tests::{row, started};
    let t = "2026-12-20T10:00:00.000Z";
    let start = || started(t, json!({}));
    let automation = || {
        started(
            t,
            json!({"turn_attribution": {"turn_trigger": "automation"}}),
        )
    };
    let say = |q: &str| user(t, THREAD, q);
    let line = |kind: &str| row(t, kind, json!({}));
    let old = |q: &str| {
        row(
            t,
            "event_msg",
            json!({"type": "user_message", "message": q}),
        )
    };
    let cases = [
        // A turn without a message is none.
        (vec![start(), say("a"), start(), say("b"), start()], "a"),
        // Nor is a compaction, in a turn of its own or not.
        (
            vec![
                start(),
                say("a"),
                start(),
                say("b"),
                start(),
                line("compacted"),
            ],
            "a",
        ),
        // An automation's turn is one, however many messages it has.
        (
            vec![
                start(),
                say("a"),
                start(),
                say("b"),
                automation(),
                say("x"),
                say("y"),
                back(t, 1),
            ],
            "a",
        ),
        // So is one that another agent's message started.
        (
            vec![
                start(),
                say("a"),
                start(),
                line("inter_agent_communication"),
            ],
            "a",
        ),
        // Without turn starts every message is one.
        (vec![old("a"), old("b")], "a"),
        // The turn being read ends where it is set back; what follows it
        // without a start is one turn.
        (
            vec![start(), say("a"), say("b"), back(t, 1), say("c"), say("d")],
            "",
        ),
    ];
    let w = World::new();
    for (i, (mut lines, left)) in cases.into_iter().enumerate() {
        lines.insert(0, head(t, THREAD, json!({})));
        lines.push(back(t, 1));
        let p = w.put(THREAD, &lines);
        let r = read_transcript_file(&p, u64::MAX, Some(THREAD)).unwrap();
        let words: Vec<String> = r.messages.iter().map(TypedMessage::own_text).collect();
        assert_eq!(words.concat(), left, "case {i}");
    }
}

/// A file put into a message in Codex is handed over like a path typed
/// anywhere, not once taken back; and nothing by a message that may be a
/// paste.
#[test]
fn a_file_put_into_a_codex_message_is_handed_over() {
    let w = World::found();
    let words = "# Files mentioned by the user:\n\n## policy.pdf: /w/in/policy.pdf\n\n## My request for Codex:\nWhat does it cost?";
    let typed = "Compare it with \"/w/in/offer.pdf\" and look at \"/w/in/shot.png\".";
    let mut lines = vec![
        head("2026-12-20T10:00:00.000Z", THREAD, json!({})),
        user("2026-12-20T10:00:01.000Z", THREAD, words),
        user("2026-12-20T10:00:02.000Z", THREAD, typed),
    ];
    w.put(THREAD, &lines);
    let now = chrono::DateTime::parse_from_rfc3339(LATER)
        .unwrap()
        .to_utc();
    let new = || -> Vec<String> {
        let l = handed_waiting(&w.data, Some(THREAD), now).unwrap();
        l.files.into_iter().map(|h| h.path).collect()
    };
    w.sweep(LATER);
    assert_eq!(new(), ["/w/in/offer.pdf", "/w/in/policy.pdf"]);
    let archive = read_archive(&w.data, THREAD).unwrap().unwrap();
    let kept = &archive.stretches[0].messages;
    assert_eq!(kept[0].handed, ["/w/in/policy.pdf"]);
    // The last message is taken back, then both.
    lines.push(back("2026-12-20T10:00:03.000Z", 1));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert_eq!(new(), ["/w/in/policy.pdf"]);
    lines.push(back("2026-12-20T10:00:04.000Z", 1));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert!(new().is_empty());
    // As long as a paste may be: only what was put into it.
    let long = format!("{typed} {}", "word ".repeat(200));
    lines.push(user("2026-12-20T10:00:05.000Z", THREAD, &long));
    lines.push(user(
        "2026-12-20T10:00:06.000Z",
        THREAD,
        &words.replace("What", &long),
    ));
    w.put(THREAD, &lines);
    w.sweep(LATER);
    assert_eq!(new(), ["/w/in/policy.pdf"]);
}
