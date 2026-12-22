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

struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    codex: PathBuf,
}

impl World {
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
        sweep_with(&self.data, now, false, &homes, &mut || {}).unwrap()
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
    let dry = sweep_with(&w.data, FOUND, true, &homes, &mut || {}).unwrap();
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
    assert!(w.entry(THREAD).unwrap().archived_pointers.is_some());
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
    // The client is told once what is copied.
    let told = tell_client_once(&w.data).unwrap();
    assert!(told.contains("passwords") && told.contains("leave_out"));
    assert!(tell_client_once(&w.data).is_none());
    // Without the client's folder known to the caller, it is still read.
    assert_eq!(sweep(&w.data, LATER, false).unwrap().listed, 1);
}

#[test]
fn a_chat_codex_moves_or_packs_stays_the_same_chat() {
    let w = World::new();
    w.sweep(FOUND);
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
    let w = World::new();
    w.sweep(FOUND);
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
    let root = w
        .codex
        .join("sessions")
        .to_string_lossy()
        .replace('\\', "/");
    w.settings(&format!("[sessions]\nroots = [\"{root}\"]\n"));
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
    let w = World::new();
    w.sweep(FOUND);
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
    let w = World::new();
    w.sweep(FOUND);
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
    assert_eq!(w.sweep(LATER).empty, 1);
    assert!(w.entry(empty).is_none());
}

#[test]
fn the_settings_leave_codex_out_or_ask_for_its_past() {
    // Left out: not looked for, nothing told.
    let w = World::new();
    w.put(THREAD, &chat(THREAD));
    w.settings("[sessions]\nleave_out = [\"codex\"]\n");
    let rep = w.sweep(FOUND);
    assert_eq!((rep.found.len(), rep.listed), (0, 0));
    // Found first, left out later: nothing more is archived.
    w.settings("");
    w.sweep(FOUND);
    w.settings("[sessions]\nleave_out = [\"codex\"]\n");
    w.put(
        THREAD,
        &[chat(THREAD), vec![user(LATER, THREAD, "More.")]].concat(),
    );
    let rep = w.sweep(LATER);
    assert_eq!((rep.listed, rep.archive.sessions), (0, 0));
    // What was copied before is all a digest shows.
    let d = w.digest(THREAD).unwrap();
    assert!(d.from_archive.unwrap().contains("leave_out"));
    assert_eq!(d.typed, 1);
    let work = chat_work(&w.data, &mut ChatCache::default(), u64::MAX).unwrap();
    assert!(work.turns.iter().all(|m| m.text != "More."));
    assert!(tell_client_once(&w.data).is_none());
    w.settings("[sessions]\nleave_out = [\"kodex\"]\n");
    let e = sessions_config(&w.data).unwrap_err().to_string();
    assert!(e.contains("claude-code, codex"), "{e}");
    // Its folder named: read whole, the past included.
    let w = World::new();
    set_time(&w.put(THREAD, &chat(THREAD)), "2026-12-19T10:00:00Z");
    let root = w
        .codex
        .join("sessions")
        .to_string_lossy()
        .replace('\\', "/");
    w.settings(&format!("[sessions]\nroots = [\"{root}\"]\n"));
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
fn a_damaged_record_of_clients_reads_nothing_and_says_so() {
    let w = World::new();
    w.sweep(FOUND);
    std::fs::write(w.data.join(CLIENTS_FILE), "{").unwrap();
    w.put(THREAD, &chat(THREAD));
    let rep = w.sweep(LATER);
    assert_eq!(rep.added, 0);
    assert!(
        rep.warnings.iter().any(|x| x.contains("remove it")),
        "{:?}",
        rep.warnings
    );
    std::fs::remove_file(w.data.join(CLIENTS_FILE)).unwrap();
    assert_eq!(w.sweep(LATER).found.len(), 1);
}

#[test]
fn a_decision_typed_in_codex_is_noted_with_its_quote() {
    let w = World::new();
    std::fs::create_dir_all(w.data.join("auto/akten")).unwrap();
    w.sweep(FOUND);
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
