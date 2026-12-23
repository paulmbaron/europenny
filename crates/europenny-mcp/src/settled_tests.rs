//! What belongs to one item is connected by it: the person says once that
//! something is paid, and its deadline is closed in every answer of every
//! chat. Synthetic papers, chats and bookings in temporary folders.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::context::ToolProfile;
use crate::context::testutil::{Env, env_without_bank};
use crate::tools::call_tool;

const DUE: &str = "2026-12-01";
const IBAN: &str = "DE00200000000000000033";

/// Sheet `id` of `type`, with refs, the due date as a fact and `deadlines`.
fn sheet(e: &Env, id: &str, kind: &str, refs: &str, total: &str, deadlines: &str) {
    let text = format!(
        "---\nid: {id}\ntitle: Paper {id}\nvault: gesundheit\ntype: {kind}\nsubject: praxis\ncounterparty: Praxis Beispiel\ndoc_date: 2026-11-01\nsource: mail:x\nread: {{extent: full, deadlines: checked}}\nrefs: {{{refs}}}\nstatus: open\nreviewed: 2026-11-02\nfacts:\n  - {{key: invoice_total, value: {total}, unit: EUR, level: document}}\n  - {{key: due_date, value: {DUE}, level: document}}\ndeadlines:\n{deadlines}---\nSynthetic.\n"
    );
    let dir = e.settings.data_dir.join("gesundheit/akten");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.md")), text).unwrap();
}

fn due(what: &str) -> String {
    format!("  - {{date: {DUE}, what: {what}}}\n")
}

/// Three invoices of one practice, due the same day in the same words, and
/// the ledger's line on the first; nothing else in the folder.
fn practice() -> Env {
    let e = env_without_bank();
    let data = &e.settings.data_dir;
    std::fs::remove_dir_all(data).unwrap();
    for (id, no) in [("bill-1", 1), ("bill-2", 2), ("bill-3", 3)] {
        let refs = format!("invoice_number: RE-1000{no}, iban: {IBAN}");
        sheet(
            &e,
            id,
            "invoice",
            &refs,
            &format!("8{no}.00"),
            &due("Invoice due"),
        );
    }
    std::fs::create_dir_all(data.join("_europenny/index/gesundheit")).unwrap();
    std::fs::write(data.join("gesundheit/ledger.md"), "ledger\n").unwrap();
    std::fs::write(
        data.join("_europenny/index/gesundheit/ledger.md.md"),
        format!("---\npath: gesundheit/ledger.md\nkind: ledger\ntitle: Ledger\nsummary: Open bills.\nsubjects: [praxis]\ndeadlines:\n{}  - {{date: {DUE}, what: Card bill due}}\n---\n", due("Invoice due")),
    )
    .unwrap();
    std::fs::create_dir_all(chats(&e)).unwrap();
    let root = chats(&e).parent().unwrap().to_path_buf();
    std::fs::write(
        data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            crate::context::display(&root)
        ),
    )
    .unwrap();
    e
}

fn chats(e: &Env) -> PathBuf {
    e.settings.db_path.parent().unwrap().join("chats/p")
}

fn call(e: &Env, name: &str, a: Value) -> Result<String, String> {
    let out = call_tool(&e.ctx(), name, a.as_object());
    if out.is_error {
        Err(out.text)
    } else {
        Ok(out.text)
    }
}

/// Chat `id` in which the person types `text` and the session notes it.
fn say(e: &Env, id: &str, day: &str, text: &str, settles: Value) -> Result<String, String> {
    let line = json!({"type": "user", "timestamp": format!("2026-12-{day}T09:00:00Z"),
        "isSidechain": false, "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": text}});
    std::fs::write(chats(e).join(format!("{id}.jsonl")), format!("{line}\n")).unwrap();
    let d = call(
        e,
        "session_digest",
        json!({"session": id, "format": "json"}),
    )?;
    let d: Value = serde_json::from_str(&d).unwrap();
    call(
        e,
        "session_note",
        json!({"session": id, "stamp": d["stamp"], "resolutions": [{
            "area": "gesundheit", "kind": "decision", "topic": "praxis-bills",
            "text": "Said what is paid.", "quote": text, "position": 1, "settles": settles}]}),
    )
}

fn deadlines(e: &Env) -> String {
    call(e, "deadlines", json!({"all_areas": true, "closed": true})).unwrap()
}

/// The open and the closed lines that name `place`.
fn state(text: &str, place: &str) -> (usize, usize) {
    let has = |l: &&str| {
        l.contains(place) && !l.starts_with("scope: ") && !l.starts_with("no longer closed: ")
    };
    let (closed, open): (Vec<&str>, Vec<&str>) = text
        .lines()
        .filter(has)
        .partition(|l| l.starts_with("closed: "));
    (open.len(), closed.len())
}

#[test]
fn what_the_person_says_is_paid_is_closed_in_every_answer() {
    let e = practice();
    let before = deadlines(&e);
    assert!(before.contains("4 overdue"), "{before}");
    // One sentence, two invoices; the third has the same payee, date and
    // words and stays open.
    let quote = "the card is settled, practice settled";
    let bills = json!([
        "bill-1",
        format!("bill-2 | {DUE}"),
        format!("gesundheit/ledger.md | {DUE} | card bill")
    ]);
    let said = say(&e, "chat-1", "10", quote, bills.clone()).unwrap();
    assert!(said.contains("1 recorded"), "{said}");
    // Named by the sheet alone, answered in full.
    let full =
        "settles bill-1 | 2026-12-01 | Invoice due | subject: praxis | action: none; bill-2 | ";
    assert!(said.contains(full), "{said}");
    let text = deadlines(&e);
    assert!(text.contains(": 1 overdue"), "{text}");
    assert_eq!(state(&text, "bill-1"), (0, 1), "{text}");
    assert_eq!(state(&text, "bill-2"), (0, 1), "{text}");
    assert_eq!(state(&text, "bill-3"), (1, 0), "{text}");
    // The ledger's line fits all three: it stays, its named one is closed.
    assert_eq!(state(&text, "gesundheit/ledger.md"), (1, 1), "{text}");
    assert!(
        text.contains("closed: bill-1 | 2026-12-01 | Invoice due | subject: praxis | action: none - the person: \"the card is settled, practice settled\" (2026-12-10, chat chat-1, d-"),
        "{text}"
    );
    // A search marks them, on the sheet and in the index.
    let found = call(&e, "search", json!({"query": "invoice due"})).unwrap();
    let line = |id: &str| found.lines().find(|l| l.contains(id)).unwrap();
    assert!(
        line(" bill-1:").ends_with("Invoice due [settled]"),
        "{found}"
    );
    assert!(!line(" bill-3:").contains("settled"), "{found}");
    let found = call(&e, "search", json!({"query": "card bill due"})).unwrap();
    assert!(
        found.contains("ledger.md [praxis]: 2026-12-01 Card bill due [settled]"),
        "{found}"
    );
    // Unasked, one line counts them.
    let text = call(&e, "deadlines", json!({})).unwrap();
    assert!(text.contains("closed by the person's words: 3"), "{text}");
    // Every other answer reads the same.
    let card = call(&e, "subject", json!({"subject": "praxis"})).unwrap();
    assert_eq!(card.matches("Invoice due").count(), 1, "{card}");
    let v: Value =
        serde_json::from_str(&call(&e, "subjects", json!({"format": "json"})).unwrap()).unwrap();
    assert!(v.to_string().contains("\"open_deadlines\":1"), "{v}");
    let digest = call(&e, "digest", json!({"as_of": "2026-12-04"})).unwrap();
    assert_eq!(
        digest.matches("[praxis] Invoice due").count(),
        1,
        "{digest}"
    );
    assert!(digest.contains(" - settles bill-1 | "), "{digest}");
    let ov = call(&e, "overview", json!({})).unwrap();
    assert!(
        ov.contains("1 overdue") && !ov.contains("4 overdue"),
        "{ov}"
    );
    // Nothing of the person's papers was written.
    let paper = e.settings.data_dir.join("gesundheit/akten/bill-1.md");
    assert!(!std::fs::read_to_string(paper).unwrap().contains("done"));
    let list = call(&e, "decisions", json!({"area": "gesundheit"})).unwrap();
    assert!(
        list.contains(
            "settles bill-1 | 2026-12-01 | Invoice due | subject: praxis | action: none; bill-2"
        ),
        "{list}"
    );
    // A later statement takes it back: what it does not name is open again.
    let said = say(
        &e,
        "chat-2",
        "11",
        "no, the second one is still open",
        json!(["bill-1"]),
    )
    .unwrap();
    assert!(
        said.contains("open again: bill-2 | 2026-12-01 | Invoice due"),
        "{said}"
    );
    let text = deadlines(&e);
    assert_eq!(state(&text, "bill-1"), (0, 1), "{text}");
    assert_eq!(state(&text, "bill-2"), (1, 0), "{text}");
    assert!(text.contains("no, the second one is still open"), "{text}");
}

/// A chat that was started in `folder`, swept.
fn chat_in(e: &Env, id: &str, folder: &std::path::Path) {
    let line = json!({"type": "user", "timestamp": "2026-12-10T09:00:00Z", "cwd": folder,
        "isSidechain": false, "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": "Sort these."}});
    let t = chats(e).join(format!("{id}.jsonl"));
    std::fs::write(&t, format!("{line}\n")).unwrap();
    let hook = json!({"session_id": id, "transcript_path": t}).to_string();
    let now = "2026-12-12T09:00:00.000Z";
    let data = &e.settings.data_dir;
    europenny_sessions::mark(data, hook.as_bytes(), now, false).unwrap();
    europenny_sessions::sweep(data, now, false).unwrap();
}

/// A work folder behind a link is no alarm in every answer: an empty one is
/// still "not found", and only one without a file names the folder.
#[test]
fn a_folder_behind_a_link_is_named_only_when_no_file_was_found() {
    let e = practice();
    let data = &e.settings.data_dir;
    std::fs::remove_dir_all(data.join("_europenny/index")).unwrap();
    std::fs::remove_file(data.join("gesundheit/ledger.md")).unwrap();
    let at = chats(&e).parent().unwrap().to_path_buf();
    std::fs::create_dir_all(at.join("real/plans")).unwrap();
    crate::on_disk::tests::link(&at.join("work"), &at.join("real"));
    chat_in(&e, "chat-l", &at.join("work/plans"));
    let ask = |tool: &str, words: &str| call(&e, tool, json!({"query": words})).unwrap();
    let text = ask("search", "zyxw");
    assert!(text.starts_with("0 hits for \"zyxw\": not found"), "{text}");
    let named = |t: &str| {
        t.lines()
            .any(|l| l.starts_with("not looked in") && l.contains("work/plans"))
    };
    assert!(named(&text), "{text}");
    let text = ask("search", "bill");
    assert!(text.contains("bill-1") && !named(&text), "{text}");
    let text = ask("recent_work", "zyxw");
    assert!(named(&text) && !text.contains("names in"), "{text}");
    let json = json!({"query": "zyxw", "format": "json"});
    for tool in ["search", "recent_work"] {
        let v: Value = serde_json::from_str(&call(&e, tool, json.clone()).unwrap()).unwrap();
        let folder = v["not_looked_in"][0].as_str().unwrap();
        assert!(folder.ends_with("work/plans"), "{v}");
    }
}

/// A folder whose names were not all read comes first among what an empty
/// answer did not look at, and nobody says all was.
#[test]
fn a_folder_cut_short_is_named_first() {
    let e = practice();
    let data = &e.settings.data_dir;
    std::fs::remove_dir_all(data.join("_europenny/index")).unwrap();
    std::fs::remove_file(data.join("gesundheit/ledger.md")).unwrap();
    let many = chats(&e).parent().unwrap().join("many");
    std::fs::create_dir_all(&many).unwrap();
    chat_in(&e, "chat-m", &many);
    let ask = || call(&e, "search", json!({"query": "zyxw"})).unwrap();
    assert!(
        ask().starts_with("0 hits for \"zyxw\": not found"),
        "{}",
        ask()
    );
    for i in 0..51 {
        std::fs::write(many.join(format!("{i}.png")), "x").unwrap();
    }
    let text = ask();
    assert!(
        text.starts_with("0 hits for \"zyxw\": not covered"),
        "{text}"
    );
    assert!(
        text.contains("not complete: names in 1 folders of chats"),
        "{text}"
    );
}

#[test]
fn a_reference_that_fits_nothing_or_two_refuses_the_note() {
    let e = practice();
    let two = format!("{}{}", due("Invoice due"), due("Last day to object"));
    sheet(&e, "bill-4", "invoice", "x: RE-10004", "84.00", &two);
    for (given, why) in [
        (
            "bill-9".to_string(),
            "no open deadline of such a sheet or file",
        ),
        (
            "bill-1 | 2026-12-02".into(),
            "no open deadline on that date",
        ),
        (format!("bill-4 | {DUE}"), "more than one deadline fits"),
    ] {
        let err = say(&e, "chat-1", "10", "bill 4 is paid", json!([given])).unwrap_err();
        assert!(
            err.contains(why) && err.contains("open deadlines: `"),
            "{err}"
        );
    }
    assert!(deadlines(&e).contains(": 6 overdue"));
    // With its words, only that one; the other of the same paper stays.
    let one = json!([format!("bill-4 | {DUE} | Invoice due")]);
    // Too short to stand alone: it waits for the person and closes nothing.
    let said = say(&e, "chat-0", "09", "bill 4 is paid", one.clone()).unwrap();
    assert!(said.contains("1 proposed"), "{said}");
    assert!(deadlines(&e).contains(": 6 overdue"));
    say(&e, "chat-1", "10", "the bill number 4 is paid", one).unwrap();
    let text = deadlines(&e);
    assert_eq!(state(&text, "Last day to object"), (1, 0), "{text}");
    assert_eq!(
        state(&text, "bill-4 | 2026-12-01 | Invoice due"),
        (0, 1),
        "{text}"
    );
    // Once the paper itself says done, the other one is not taken for it.
    let done = two.replacen("Invoice due}", "Invoice due, done: true}", 1);
    sheet(&e, "bill-4", "invoice", "x: RE-10004", "84.00", &done);
    let text = deadlines(&e);
    assert_eq!(state(&text, "Last day to object"), (1, 0), "{text}");
    // The same words in another order are that deadline; others are not.
    let e = practice();
    say(
        &e,
        "chat-1",
        "10",
        "the first of the bills is paid",
        json!(["bill-1"]),
    )
    .unwrap();
    for (what, want) in [("due: invoice", (0, 1)), ("Pay the practice", (1, 0))] {
        sheet(
            &e,
            "bill-1",
            "invoice",
            &format!("invoice_number: RE-10001, iban: {IBAN}"),
            "81.00",
            &due(&format!("\"{what}\"")),
        );
        assert_eq!(state(&deadlines(&e), "bill-1"), want, "{what}");
    }
}

#[test]
fn a_twin_closes_with_the_one_paper_it_fits() {
    let ledger = json!([format!("gesundheit/ledger.md | {DUE} | Invoice due")]);
    for (settles, bill) in [(json!(["bill-1"]), (0, 1)), (ledger.clone(), (0, 1))] {
        let e = practice();
        for id in ["bill-2", "bill-3"] {
            let p = format!("gesundheit/akten/{id}.md");
            std::fs::remove_file(e.settings.data_dir.join(p)).unwrap();
        }
        say(&e, "chat-1", "10", "the practice bill is paid", settles).unwrap();
        let text = deadlines(&e);
        assert_eq!(state(&text, "bill-1"), bill, "{text}");
        // Its other line stays.
        assert_eq!(state(&text, "gesundheit/ledger.md"), (1, 1), "{text}");
    }
    // Beside three invoices the line named closes alone.
    let e = practice();
    say(&e, "chat-1", "10", "the practice bill is paid", ledger).unwrap();
    let text = deadlines(&e);
    for id in ["bill-1", "bill-2", "bill-3"] {
        assert_eq!(state(&text, id), (1, 0), "{text}");
    }
    assert_eq!(state(&text, "gesundheit/ledger.md"), (1, 1), "{text}");
}

#[test]
fn an_unattended_statement_closes_nothing_until_confirmed() {
    let mut e = practice();
    let quote = "the first of the bills is paid";
    e.settings.profile = ToolProfile::Unattended;
    let said = say(&e, "chat-1", "10", quote, json!(["bill-1"])).unwrap();
    e.settings.profile = ToolProfile::Full;
    assert!(said.contains("1 proposed"), "{said}");
    assert_eq!(state(&deadlines(&e), "bill-1"), (1, 0));
    let list = call(&e, "decisions", json!({"area": "gesundheit"})).unwrap();
    assert!(list.contains("was written unattended"), "{list}");
    let id = list
        .split_whitespace()
        .find(|w| w.starts_with("d-"))
        .unwrap();
    call(&e, "decision_confirm", json!({"id": id, "answer": "yes"})).unwrap();
    assert_eq!(state(&deadlines(&e), "bill-1"), (0, 1));
}

#[test]
fn records_that_cannot_be_read_are_named_in_one_line() {
    let e = practice();
    let quote = "the first of the bills is paid";
    say(&e, "chat-1", "10", quote, json!(["bill-1"])).unwrap();
    let count = |text: &str| text.matches("statements: ").count();
    assert_eq!(count(&deadlines(&e)), 0);
    let file = e.settings.data_dir.join("_europenny/decisions.md");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("- state: ", "- stat: ")).unwrap();
    let text = deadlines(&e);
    assert_eq!(count(&text), 1, "{text}");
    assert_eq!(state(&text, "bill-1"), (1, 0), "{text}");
    for (tool, a) in [
        ("subject", json!({"subject": "praxis"})),
        ("overview", json!({})),
        ("digest", json!({})),
    ] {
        let text = call(&e, tool, a).unwrap();
        assert_eq!(count(&text), 1, "{tool}: {text}");
    }
}

/// Bookings (date, amount, purpose, IBAN) in the store.
fn book(e: &Env, rows: &[(&str, &str, &str, &str)]) {
    let profile = europenny_bank::Profile::from_toml_str(
        "name = \"beispielbank\"\ndelimiter = \";\"\ndate_format = \"yyyy-mm-dd\"\ncurrency = \"EUR\"\n[amount]\ndecimal_separator = \",\"\n[columns]\nbooking_date = \"Buchung\"\namount = \"Betrag\"\npayee = \"Name\"\npurpose = \"Zweck\"\niban = \"IBAN\"\nkind = \"Art\"\naccount_id = \"Konto\"\n[kinds]\n\"Zahlung\" = \"transfer\"\n",
    )
    .unwrap();
    let mut csv = String::from("Buchung;Betrag;Name;Zweck;IBAN;Art;Konto\n");
    for (date, amount, purpose, iban) in rows {
        csv.push_str(&format!(
            "{date};{amount};Praxis Beispiel;{purpose};{iban};Zahlung;DE00100000000000000022\n"
        ));
    }
    let rows = europenny_bank::parse_csv(csv.as_bytes(), &profile).unwrap();
    europenny_bank::Store::open(&e.settings.db_path)
        .unwrap()
        .import(&rows, "b.csv", "2026-12-04T07:00:00Z")
        .unwrap();
}

#[test]
fn a_booking_that_fits_is_a_hint_and_closes_nothing() {
    let by_ref = ("2026-11-20", "-81,00", "Rechnung RE-10001", "");
    let hint = |rows: &[(&str, &str, &str, &str)]| {
        let e = practice();
        book(&e, rows);
        let text = deadlines(&e);
        assert_eq!(state(&text, "closed: ").1, 0, "{text}");
        assert!(text.contains(": 4 overdue"), "{text}");
        text.contains("bill-1: possible payment of 81.00 EUR on 2026-11-20; ask the person\n")
    };
    assert!(hint(&[by_ref]));
    assert!(hint(&[("2026-11-20", "-81,00", "Danke", IBAN)]));
    for row in [
        // Another amount, by a cent too; the name alone; before the invoice.
        ("2026-11-20", "-81,01", "Rechnung RE-10001", IBAN),
        ("2026-11-20", "-81,00", "Danke", ""),
        ("2026-10-20", "-81,00", "Rechnung RE-10001", IBAN),
    ] {
        assert!(!hint(&[row]), "{row:?}");
    }
    // Money back from that payee after it removes the hint, not before it.
    assert!(!hint(&[by_ref, ("2026-11-25", "81,00", "Rueckgabe", "")]));
    assert!(hint(&[by_ref, ("2026-11-15", "20,00", "Erstattung", "")]));
    // Said to be paid: no question is left.
    let e = practice();
    book(&e, &[by_ref]);
    say(
        &e,
        "chat-1",
        "10",
        "the first of the bills is paid",
        json!(["bill-1"]),
    )
    .unwrap();
    let text = deadlines(&e);
    assert!(!text.contains("possible payment"), "{text}");
}

/// The ledger `gesundheit/praxis.md` with `rows`, beside the three invoices.
fn index_ledger(e: &Env, sha256: &str, rows: &str) {
    let data = &e.settings.data_dir;
    std::fs::write(data.join("gesundheit/praxis.md"), "praxis\n").unwrap();
    std::fs::write(
        data.join("_europenny/index/gesundheit/praxis.md.md"),
        format!("---\npath: gesundheit/praxis.md\nkind: ledger\ntitle: Bills\nsummary: Open bills.\nsubjects: [dentist, insurance]\nsha256: {sha256}\ndeadlines:\n{rows}---\n"),
    )
    .unwrap();
}

fn row(subject: &str, more: &str) -> String {
    format!("  - {{date: {DUE}, what: Invoice due, subject: {subject}{more}}}\n")
}

/// One ledger, one day, the same words, two payees: "the dentist is paid"
/// must leave the insurance open.
#[test]
fn two_rows_of_one_ledger_that_differ_in_subject_are_two_deadlines() {
    let e = practice();
    let rows = row("dentist", "") + &row("insurance", "");
    index_ledger(&e, &"a".repeat(64), &rows);
    let ledger = format!("gesundheit/praxis.md | {DUE} | Invoice due");
    let quote = "the invoice of the dentist is paid";
    let err = say(&e, "chat-1", "10", quote, json!([ledger])).unwrap_err();
    for part in ["more than one", "subject: dentist", "subject: insurance"] {
        assert!(err.contains(part), "{part}: {err}");
    }
    let dentist = json!([format!("{ledger} | subject: dentist")]);
    say(&e, "chat-1", "10", quote, dentist).unwrap();
    let text = deadlines(&e);
    assert_eq!(state(&text, "praxis.md"), (1, 1), "{text}");
    let closed = text.lines().find(|l| l.starts_with("closed: ")).unwrap();
    assert!(closed.contains("subject: dentist"), "{text}");
    // The ledger is edited all the time; its rows keep what was said.
    let more = rows + &row("dentist", ", action: Object");
    index_ledger(&e, &"b".repeat(64), &more);
    let text = deadlines(&e);
    assert_eq!(state(&text, "praxis.md"), (2, 1), "{text}");
    // Its row is gone, the other of the dentist is not taken for it; the
    // answer says that the statement closes nothing by now.
    let left = row("insurance", "") + &row("dentist", ", action: Object");
    index_ledger(&e, &"c".repeat(64), &left);
    let text = deadlines(&e);
    assert_eq!(state(&text, "praxis.md"), (2, 0), "{text}");
    let gone =
        format!("no longer closed: {ledger} | subject: dentist | action: none - the person: ");
    assert!(text.contains(&gone), "{text}");
    let text = call(&e, "deadlines", json!({})).unwrap();
    let line = "closed by the person's words: 0, no longer closed: 1";
    assert!(text.contains(line), "{text}");
}

/// The sheet of an invoice that holds another invoice now is open again.
#[test]
fn another_invoice_on_the_same_sheet_is_open() {
    let e = practice();
    let quote = "the first of the bills is paid";
    say(&e, "chat-1", "10", quote, json!(["bill-1"])).unwrap();
    assert_eq!(state(&deadlines(&e), "bill-1"), (0, 1));
    let refs = "invoice_number: RE-20001";
    sheet(&e, "bill-1", "invoice", refs, "81.00", &due("Invoice due"));
    let text = deadlines(&e);
    assert_eq!(state(&text, "bill-1"), (1, 0), "{text}");
    assert!(text.contains("no longer closed: bill-1 | "), "{text}");
}
