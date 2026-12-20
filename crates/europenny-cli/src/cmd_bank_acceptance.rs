//! Acceptance cases through the CLI on a real temporary store: each case
//! writes invented exports into a temporary directory, imports them with
//! `bank import` and asserts the text and the JSON of the commands that
//! read the store. Nothing assumes coverage: the store records it.

use super::*;

/// The joint account (shown as "ending 0011").
const JOINT: &str = "DE00100000000000000011";
/// The main account (shown as "ending 0022").
const MAIN: &str = "DE00100000000000000022";

/// An invented bank's export, without and with a running balance.
const PROFILE: &str = r#"
name = "beispielbank"
delimiter = ";"
date_format = "dd.mm.yyyy"
currency = "EUR"
[amount]
decimal_separator = ","
thousands_separator = "."
[columns]
booking_date = "Buchung"
amount = "Betrag"
payee = "Name"
kind = "Art"
account_id = "Konto"
purpose = "Zweck"
[kinds]
"Lastschrift" = "direct_debit"
"Dauerauftrag" = "standing_order"
"Ueberweisung" = "transfer"
"#;

/// One export row.
#[derive(Clone)]
struct Row {
    date: String,
    amount: String,
    name: String,
    kind: &'static str,
    account: &'static str,
    purpose: String,
    balance: Option<String>,
}

fn row(date: &str, amount: &str, name: &str, kind: &'static str, account: &'static str) -> Row {
    Row {
        date: date.to_string(),
        amount: amount.to_string(),
        name: name.to_string(),
        kind,
        account,
        purpose: String::new(),
        balance: None,
    }
}

/// Rent of 950,00 by standing order on the 1st of each `(year, month)`.
fn rent(months: &[(i32, u32)], account: &'static str) -> Vec<Row> {
    months
        .iter()
        .map(|(y, m)| {
            row(
                &format!("{y}-{m:02}-01"),
                "-950,00",
                "Vermietung Beispielhof",
                "Dauerauftrag",
                account,
            )
        })
        .collect()
}

/// A kiosk debit on `date`: the export reaches that day.
fn kiosk(date: &str, account: &'static str) -> Row {
    row(date, "-5,00", "Kiosk", "Lastschrift", account)
}

/// A temporary directory with the profile and a store in it.
struct Bank {
    dir: tempfile::TempDir,
    db: String,
}

impl Bank {
    fn new(tag: &str) -> Bank {
        let dir = tempfile::Builder::new()
            .prefix(&format!("europenny-acceptance-{tag}-"))
            .tempdir()
            .unwrap();
        let mut profile = PROFILE.to_string();
        std::fs::write(dir.path().join("plain.toml"), &profile).unwrap();
        profile = profile.replace(
            "purpose = \"Zweck\"",
            "purpose = \"Zweck\"\nbalance = \"Saldo\"",
        );
        std::fs::write(dir.path().join("saldo.toml"), &profile).unwrap();
        let db = dir.path().join("bank.db").to_str().unwrap().to_string();
        Bank { dir, db }
    }

    /// Write `rows` as an export (with a balance column when a row has
    /// one) and import it; the import's text.
    fn import(&self, file: &str, rows: &[Row]) -> String {
        self.import_with(file, rows, &[])
    }

    /// [`Bank::import`] with more arguments (`--json`).
    fn import_with(&self, file: &str, rows: &[Row], more: &[&str]) -> String {
        let saldo = rows.iter().any(|r| r.balance.is_some());
        let mut s = String::from("Buchung;Betrag;Name;Art;Konto;Zweck");
        s.push_str(if saldo { ";Saldo\n" } else { "\n" });
        for r in rows {
            let d = Date::parse_iso(&r.date).unwrap();
            s.push_str(&format!(
                "{:02}.{:02}.{};{};{};{};{};{}",
                d.day(),
                d.month(),
                d.year(),
                r.amount,
                r.name,
                r.kind,
                r.account,
                r.purpose
            ));
            if saldo {
                s.push(';');
                s.push_str(r.balance.as_deref().unwrap_or(""));
            }
            s.push('\n');
        }
        let path = self.dir.path().join(file);
        std::fs::write(&path, s).unwrap();
        let profile = self
            .dir
            .path()
            .join(if saldo { "saldo.toml" } else { "plain.toml" });
        let mut args = vec![
            "import",
            path.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
        ];
        args.extend_from_slice(more);
        self.run(&args)
    }

    fn args<'a>(&'a self, args: &[&'a str]) -> Vec<&'a str> {
        let mut v: Vec<&str> = args.to_vec();
        v.push("--db");
        v.push(&self.db);
        v
    }

    fn try_run(&self, args: &[&str]) -> Result<String> {
        let args = self.args(args);
        let argv = std::iter::once("europenny bank").chain(args.iter().copied());
        let parsed = BankArgs::try_parse_from(argv).unwrap();
        let mut buf = Vec::new();
        execute(
            parsed.command,
            Date::parse_iso("2026-12-20").unwrap(),
            "2026-12-20T08:00:00Z",
            &mut buf,
        )?;
        Ok(String::from_utf8(buf).unwrap())
    }

    fn run(&self, args: &[&str]) -> String {
        self.try_run(args).unwrap()
    }

    fn fail(&self, args: &[&str]) -> String {
        format!("{:#}", self.try_run(args).unwrap_err())
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut a = args.to_vec();
        a.push("--json");
        serde_json::from_str(&self.run(&a)).unwrap()
    }

    fn findings(&self, as_of: &str) -> (String, Value) {
        (
            self.run(&["findings", "--as-of", as_of]),
            self.json(&["findings", "--as-of", as_of]),
        )
    }
}

/// Findings of `kind` in a findings JSON.
fn of_kind<'a>(v: &'a Value, kind: &str) -> Vec<&'a Value> {
    v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == kind)
        .collect()
}

/// Acceptance: an account closed in October with the rent on it. Nothing
/// expected after the closing date is missing or unchecked; a closing date
/// before the account's last booking is refused naming it; the latest word
/// of the person holds (reopened, then closed again).
#[test]
fn an_account_closed_in_october_expects_nothing_after_it() {
    let bank = Bank::new("closed");
    let mut joint = rent(&(1..=10).map(|m| (2026, m)).collect::<Vec<_>>(), JOINT);
    joint.push(kiosk("2026-10-02", JOINT));
    bank.import("joint.csv", &joint);
    bank.import(
        "main.csv",
        &[kiosk("2026-09-01", MAIN), kiosk("2026-12-19", MAIN)],
    );
    let (text, v) = bank.findings("2026-12-20");
    assert!(
        text.contains("account ending 0011: no bookings since 2026-10-02;"),
        "{text}"
    );
    assert_eq!(of_kind(&v, "stale_account").len(), 1, "{v:#}");
    // A closing date before its last booking: refused, naming it.
    let e = bank.fail(&[
        "close-account",
        "0011",
        "--from",
        "2026-10-01",
        "--words",
        "moved banks",
    ]);
    assert!(
        e.contains("has bookings on or after 2026-10-01; the newest is 2026-10-02 Kiosk -5.00 EUR"),
        "{e}"
    );
    let closed = bank.run(&[
        "close-account",
        "0011",
        "--from",
        "2026-10-03",
        "--words",
        "moved to the main account",
    ]);
    assert_eq!(
        closed,
        "account ending 0011 closed from 2026-10-03 (moved to the main account); payments expected on it after that are not expected\n"
    );
    let (text, v) = bank.findings("2026-12-20");
    assert!(!text.contains("Vermietung"), "{text}");
    assert!(!text.contains("bank data ends"), "{text}");
    assert!(of_kind(&v, "stale_account").is_empty(), "{v:#}");
    assert_eq!(v["horizon"]["unchecked_count"], 0, "{v:#}");
    // Reopened: judged again, the statement is back.
    let reopened = bank.json(&["reopen-account", "0011", "--words", "closed by mistake"]);
    assert_eq!(reopened["reopened"], true);
    let (text, _) = bank.findings("2026-12-20");
    assert!(
        text.contains("account ending 0011: no bookings since 2026-10-02;"),
        "{text}"
    );
    assert!(
        bank.fail(&["reopen-account", "0011", "--words", "again"])
            .contains("is not recorded as closed")
    );
    // Closed again: the latest word holds.
    bank.run(&[
        "close-account",
        "0011",
        "--from",
        "2026-10-03",
        "--words",
        "closed after all",
    ]);
    let (_, v) = bank.findings("2026-12-20");
    assert!(of_kind(&v, "stale_account").is_empty(), "{v:#}");
}

/// Acceptance: rent on an account whose export ended early cannot be
/// checked: not missing, nothing outstanding, and said so.
#[test]
fn rent_on_an_account_whose_export_ended_early_cannot_be_checked() {
    let bank = Bank::new("early");
    let mut joint = rent(&(1..=9).map(|m| (2026, m)).collect::<Vec<_>>(), JOINT);
    joint.push(kiosk("2026-09-30", JOINT));
    bank.import("joint.csv", &joint);
    bank.import(
        "main.csv",
        &[kiosk("2026-09-01", MAIN), kiosk("2026-11-14", MAIN)],
    );
    let (text, v) = bank.findings("2026-11-15");
    assert!(
        text.contains("account ending 0011: no bookings since 2026-09-30; 2 expected payments cannot be checked: Vermietung Beispielhof. It was not booked on any other account since."),
        "{text}"
    );
    assert!(
        !text.contains("missing_payment") && !text.contains("stopped_series"),
        "{text}"
    );
    assert!(of_kind(&v, "missing_payment").is_empty() && of_kind(&v, "stopped_series").is_empty());
    assert!(
        v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["outstanding_total_minor"].is_null())
    );
    assert_eq!(v["horizon"]["unchecked_count"], 2, "{v:#}");
    assert_eq!(
        v["horizon"]["unchecked"][0]["why"],
        "account ending 0011 has data only up to 2026-09-30"
    );
}

/// Acceptance: one extra booking and two gaps. The extra is counted for the
/// older gap once, which stays a visible info line (it may have been a
/// double charge); the newer gap is missing; no duplicate.
#[test]
fn one_extra_and_two_gaps_close_one_gap_and_report_no_duplicate() {
    let bank = Bank::new("extra");
    let months: Vec<(i32, u32)> = (10..=12)
        .map(|m| (2025, m))
        .chain((1..=9).filter(|m| *m != 6 && *m != 7).map(|m| (2026, m)))
        .collect();
    let mut rows = rent(&months, MAIN);
    rows.push(row(
        "2026-08-05",
        "-950,00",
        "Vermietung Beispielhof",
        "Dauerauftrag",
        MAIN,
    ));
    rows.push(kiosk("2026-09-19", MAIN));
    bank.import("main.csv", &rows);
    let (text, v) = bank.findings("2026-09-20");
    assert!(
        text.contains("INFO     missing_payment   Vermietung Beispielhof: the monthly payment of 2026-06-01 was not paid on time; the extra booking of 2026-08-05 is counted for it (a catch-up): if that was a double charge, 2026-06-01 is still open."),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.contains("WARNING  missing_payment") && l.contains("around 2026-07-01")),
        "{text}"
    );
    assert!(!text.contains("duplicate_payment"), "{text}");
    let gaps = of_kind(&v, "missing_payment");
    assert_eq!(gaps.len(), 2, "{v:#}");
    let paid = gaps
        .iter()
        .find(|f| f["expected_date"] == "2026-06-01")
        .unwrap();
    assert_eq!(paid["state"], "open");
    assert_eq!(paid["severity"], "info");
    assert_eq!(paid["evidence"].as_str().unwrap().len(), 66, "{paid:#}");
}

/// Acceptance and the reviewer's case (item 1): nine transfers on the only
/// account, its export ending in September, asked in December. Where the
/// data ends is said, and the account's own statement too; with data to
/// December the series stopped.
#[test]
fn nine_transfers_ending_in_september_asked_in_december() {
    let bank = Bank::new("nine");
    let mut rows: Vec<Row> = (1..=9)
        .map(|m| {
            row(
                &format!("2026-{m:02}-15"),
                "-200,00",
                "Tilda Beispiel",
                "Ueberweisung",
                MAIN,
            )
        })
        .collect();
    rows.push(kiosk("2026-09-30", MAIN));
    bank.import("main.csv", &rows);
    let (text, v) = bank.findings("2026-12-18");
    assert!(
        text.contains(
            "  bank data ends 2026-09-30; 2 payments expected since then cannot be checked."
        ),
        "{text}"
    );
    assert!(
        text.contains("account ending 0022: no bookings since 2026-09-30; 2 expected payments cannot be checked: Tilda Beispiel. Import a newer export"),
        "{text}"
    );
    assert_eq!(v["horizon"]["unchecked_count"], 2);
    assert_eq!(of_kind(&v, "stale_account").len(), 1);
    // With data to December the series stopped, saying what supports it.
    bank.import(
        "main-late.csv",
        &[kiosk("2026-09-30", MAIN), kiosk("2026-12-17", MAIN)],
    );
    let (text, v) = bank.findings("2026-12-18");
    assert!(!text.contains("bank data ends"), "{text}");
    let stopped = of_kind(&v, "stopped_series");
    assert_eq!(stopped.len(), 1, "{v:#}");
    assert_eq!(stopped[0]["severity"], "warning");
    assert_eq!(stopped[0]["coverage"], "exported, not balance-proven");
}

/// Rows with a running balance: `months` of rent on the 1st and a kiosk
/// debit on the 15th, from 2,000.00, each row's balance after it. Rents
/// in `unbooked` left the account (the balance shows it) but are not in
/// the export.
fn with_balance(months: &[u32], unbooked: &[u32]) -> Vec<Row> {
    let mut balance: i64 = 200_000;
    let mut out = Vec::new();
    let euro = |c: i64| format!("{},{:02}", c / 100, (c % 100).abs());
    for m in months {
        balance -= 95_000;
        balance += 100_000;
        if !unbooked.contains(m) {
            let mut r = row(
                &format!("2026-{m:02}-01"),
                "1000,00",
                "Musterwerk Gehalt",
                "Ueberweisung",
                MAIN,
            );
            r.balance = Some(euro(balance + 95_000));
            out.push(r);
            let mut r = rent(&[(2026, *m)], MAIN).remove(0);
            r.balance = Some(euro(balance));
            out.push(r);
        } else {
            let mut r = row(
                &format!("2026-{m:02}-01"),
                "1000,00",
                "Musterwerk Gehalt",
                "Ueberweisung",
                MAIN,
            );
            r.balance = Some(euro(balance + 95_000));
            out.push(r);
        }
        balance -= 500;
        let mut k = kiosk(&format!("2026-{m:02}-15"), MAIN);
        k.balance = Some(euro(balance));
        out.push(k);
    }
    out
}

/// Reviewer's case (item 4): an export whose balances do not close over
/// October (the bank took the rent, the export lacks the row). October's
/// rent is not missing: it cannot be checked, the balances that do not
/// close are named, and what to do is said.
#[test]
fn a_broken_interval_of_an_export_cannot_support_missing() {
    let bank = Bank::new("broken");
    let mut rows = with_balance(&(1..=11).collect::<Vec<_>>(), &[10]);
    let mut last = kiosk("2026-11-20", MAIN);
    last.balance = Some(String::new());
    rows.push(last);
    let report = bank.import("saldo.csv", &rows);
    assert!(report.contains("broken"), "{report}");
    let (text, v) = bank.findings("2026-11-20");
    assert!(!text.contains("missing_payment"), "{text}");
    let unchecked = v["horizon"]["unchecked"].as_array().unwrap();
    let october = unchecked
        .iter()
        .find(|u| u["expected_date"] == "2026-10-01")
        .unwrap_or_else(|| panic!("{v:#}"));
    let why = october["why"].as_str().unwrap();
    assert!(
        why.starts_with("the balances of account ending 0022 from ")
            && why.contains(
                "do not close (difference -950.00 EUR): import the export or statement covering "
            ),
        "{why}"
    );
    let status = bank.run(&["status"]);
    assert!(status.contains("unproven"), "{status}");
}

/// Reviewer's case (item 10): a day's rows in the file newest first, the
/// profile declaring no order: the balance chain gives the order and the
/// export is proven. A day whose balances chain in neither order gives no
/// anchor, said in the import's text and JSON.
#[test]
fn the_balance_chain_gives_a_days_row_order() {
    let bank = Bank::new("chain");
    let mut rows = with_balance(&[9, 10, 11], &[]);
    // The 1st's two rows newest first in the file.
    for pair in rows.chunks_mut(3) {
        pair.swap(0, 1);
    }
    let mut last = kiosk("2026-11-20", MAIN);
    last.balance = Some(String::new());
    rows.push(last);
    let report = bank.import("chain.csv", &rows);
    assert!(
        report.contains("proven, account ending 0022, 2026-09-01 to 2026-11-15"),
        "{report}"
    );
    // A day whose two balances chain in neither order.
    let other = Bank::new("nochain");
    let mut rows = with_balance(&[9, 10], &[]);
    rows[0].balance = Some("1,00".to_string());
    let mut last = kiosk("2026-10-20", MAIN);
    last.balance = Some(String::new());
    rows.push(last);
    let report = other.import("nochain.csv", &rows);
    let note = "no balance anchor for account ending 0022, 2026-09-01: the balances of its 2 rows chain in neither order";
    assert!(report.contains(note), "{report}");
    let json_store = Bank::new("nochain-json");
    let v: Value =
        serde_json::from_str(&json_store.import_with("nochain.csv", &rows, &["--json"])).unwrap();
    assert!(
        v["report"]["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == note),
        "{v:#}"
    );
}

/// Reviewer's case (item 9): a purpose that carries a stored booking's id
/// is shown as it is, in text and JSON; JSON keeps every full id and adds
/// `short_id` beside a booking's `id`.
#[test]
fn ids_are_shortened_only_where_they_are_ids() {
    let bank = Bank::new("ids");
    bank.import(
        "a.csv",
        &[kiosk("2026-10-01", MAIN), kiosk("2026-10-20", MAIN)],
    );
    let v = bank.json(&["counterparty", "Kiosk"]);
    let first = v["bookings"][0]["id"].as_str().unwrap().to_string();
    let short = v["bookings"][0]["short_id"].as_str().unwrap().to_string();
    assert!(first.len() > 64 && short.len() < 20, "{v:#}");
    assert!(first.starts_with(&short[..10]));
    // A later booking whose purpose quotes that id in full.
    let mut quoting = row("2026-10-21", "5,00", "Kiosk", "Ueberweisung", MAIN);
    quoting.purpose = format!("Erstattung zu {first}");
    bank.import("b.csv", &[quoting, kiosk("2026-10-22", MAIN)]);
    let text = bank.run(&["counterparty", "Kiosk", "--raw"]);
    assert!(text.contains(&format!("Erstattung zu {first}")), "{text}");
    let v = bank.json(&["counterparty", "Kiosk", "--raw"]);
    let quoted = v["bookings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["amount_minor"] == 500)
        .unwrap();
    assert_eq!(quoted["purpose"], format!("Erstattung zu {first}"));
    assert!(quoted["raw_row"].as_str().unwrap().contains(&first));
    assert!(quoted["short_id"].is_string() && quoted["id"].as_str().unwrap().len() > 64);
    // Where an id is shown as an id, it is short.
    let r = bank.run(&["retire", &short, "--reason", "test"]);
    assert!(r.starts_with(&format!("retired {short} ")), "{r}");
    assert!(!r.contains(&first), "{r}");
}

/// Item 11: the migration notice shows until a writing command after the
/// upgrade records it as shown; reading never does, and it says so.
#[test]
fn the_migration_notice_shows_until_a_writing_command_records_it() {
    let bank = Bank::new("notice");
    let mut rows = rent(&(1..=11).map(|m| (2026, m)).collect::<Vec<_>>(), MAIN);
    rows.retain(|r| r.date != "2026-09-01");
    rows.push(kiosk("2026-11-20", MAIN));
    bank.import("main.csv", &rows);
    let (_, v) = bank.findings("2026-11-20");
    let id = of_kind(&v, "missing_payment")[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // An acknowledgement as migrated from schema 3.
    rusqlite::Connection::open(&bank.db)
        .unwrap()
        .execute(
            "INSERT INTO finding_answers (finding_key, finding_id, state, words, answered_at, migrated)
             VALUES (?1, ?1, 'seen', 'paid in cash', '2026-11-01T08:00:00Z', 1)",
            [&id],
        )
        .unwrap();
    for _ in 0..2 {
        let (text, v) = bank.findings("2026-11-20");
        assert!(
            text.contains("Old acknowledgements now only mean seen: 1 finding answered before is visible again. Answer it with seen, explained, skip_once or not_applicable. This note shows until a bank command that writes (an import or an answer) records it as shown; reading never does."),
            "{text}"
        );
        assert!(v["notice"].as_str().unwrap().contains("reading never does"));
    }
    // A writing command records it.
    bank.import("again.csv", &[kiosk("2026-11-20", MAIN)]);
    let (text, v) = bank.findings("2026-11-20");
    assert!(!text.contains("Old acknowledgements"), "{text}");
    assert!(v["notice"].is_null(), "{v:#}");
}
