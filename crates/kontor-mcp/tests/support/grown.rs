//! A grown, synthetic data folder: 400 sheets, as a household has after a
//! year or two of monthly bills. 30 subjects with a contract, a letter and
//! eight invoices each, and one utility with a contract, a letter and 98
//! invoices (eight years of monthly bills). 1,200 inbox files.
//! Deterministic: the same folder every time. Invented names and amounts only.

#![allow(dead_code)]

use std::fmt::Write as _;
use std::path::Path;

pub const SUBJECTS: usize = 31;
pub const SHEETS: usize = 400;
/// The subject with the most sheets.
pub const BIG: usize = 30;
pub const INBOX_FILES: usize = 1200;

const VAULTS: [&str; 4] = ["vertraege", "wohnen", "versicherung", "auto"];

/// (subject type, the standing monthly key, an alias of it or the key)
const KINDS: [(&str, &str, &str); 5] = [
    ("lease", "monthly_rate", "leasingrate"),
    ("insurance", "monthly_premium", "monthly_premium"),
    ("membership", "monthly_fee", "monatsbeitrag"),
    ("utility", "monthly_advance", "monthly_advance"),
    ("telecom", "monthly_fee", "monthly_fee"),
];

pub fn subject(i: usize) -> String {
    format!("s{i:02}-beispiel-{}", kind(i).0)
}

fn kind(i: usize) -> (&'static str, &'static str, &'static str) {
    if i == BIG {
        KINDS[3]
    } else {
        KINDS[i % KINDS.len()]
    }
}

fn money(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

#[allow(clippy::too_many_arguments)]
fn sheet(
    id: &str,
    vault: &str,
    doc_type: &str,
    subject: &str,
    stype: &str,
    supersedes: Option<&str>,
    facts: &[String],
    deadlines: &[String],
) -> String {
    let mut s = format!(
        "---\nid: {id}\ntitle: Synthetic {doc_type} {id}\nvault: {vault}\ntype: {doc_type}\nsubject: {subject}\nsubject_type: {stype}\ncounterparty: Beispiel {} GmbH\ndoc_date: {}\nsource: eingang/{id}.pdf\nstatus: open\nreviewed: {}\n",
        &subject[..3],
        &id[..10],
        &id[..10]
    );
    if let Some(sup) = supersedes {
        let _ = writeln!(s, "supersedes: [{sup}]");
    }
    if facts.is_empty() {
        s.push_str("facts: []\n");
    } else {
        s.push_str("facts:\n");
        for f in facts {
            let _ = writeln!(s, "  - {f}");
        }
    }
    if !deadlines.is_empty() {
        s.push_str("deadlines:\n");
        for d in deadlines {
            let _ = writeln!(s, "  - {d}");
        }
    }
    s.push_str("---\nSynthetic sheet for the timing and digest tests.\n");
    s
}

/// Write the folder into `root` (which must exist).
pub fn build(root: &Path) {
    for v in VAULTS {
        std::fs::create_dir_all(root.join(v).join("akten")).unwrap();
    }
    let mut written = 0;
    for i in 0..SUBJECTS {
        let (stype, key, alias) = kind(i);
        let subj = subject(i);
        let vault = VAULTS[i % VAULTS.len()];
        let base = 2_000 + (i as i64) * 731;
        let year = 2025;
        let contract = format!("{year}-01-{:02}-{subj}-vertrag", 1 + i % 27);
        let mut facts = vec![
            format!(
                "{{key: {key}, value: {}, unit: EUR, level: document}}",
                money(base)
            ),
            "{key: notice_period, value: 3, unit: months, level: document}".to_string(),
            format!("{{key: start_date, value: {year}-02-01, level: document}}"),
            format!("{{key: vertragsnummer_x, value: V-{i:04}-77, level: document}}"),
            format!(
                "{{key: grundgebuehr_x, value: {}, unit: EUR, level: document}}",
                money(500 + i as i64)
            ),
        ];
        if i % 7 == 0 {
            facts.push(format!(
                "{{key: kosten_monat_x, value: {}, unit: EUR, level: document}}",
                money(base)
            ));
        }
        let text = sheet(
            &contract,
            vault,
            "contract",
            &subj,
            stype,
            None,
            &facts,
            &[format!(
                "{{date: {}-12-31, what: Cancel or renew}}",
                year + 1
            )],
        );
        std::fs::write(
            root.join(vault)
                .join("akten")
                .join(format!("{contract}.md")),
            text,
        )
        .unwrap();
        written += 1;
        // A price letter: replaces the contract, or (every fifth subject)
        // contradicts it without replacing it.
        let letter = format!("{year}-06-{:02}-{subj}-preis", 1 + i % 27);
        let sup = (i % 5 != 0).then_some(contract.as_str());
        let text = sheet(
            &letter,
            vault,
            "letter",
            &subj,
            stype,
            sup,
            &[
                format!(
                    "{{key: {alias}, value: {}, unit: EUR, level: document}}",
                    money(base + 150)
                ),
                format!("{{key: fee_change_from, value: {year}-07-01, level: document}}"),
            ],
            &[],
        );
        std::fs::write(
            root.join(vault).join("akten").join(format!("{letter}.md")),
            text,
        )
        .unwrap();
        written += 1;
        // Monthly invoices from March on.
        let invoices = if i == BIG { 98 } else { 8 };
        for m in 0..invoices {
            let (y, month) = (year + (2 + m) / 12, 1 + (2 + m) % 12);
            let id = format!("{y}-{month:02}-15-{subj}-rechnung");
            let total = base + 150 + (m as i64 * 37 + i as i64 * 11) % 400;
            let mut facts = vec![
                format!(
                    "{{key: invoice_total, value: {}, unit: EUR, level: document}}",
                    money(total)
                ),
                format!("{{key: due_date, value: {y}-{month:02}-28, level: document}}"),
                format!(
                    "{{key: verbrauch_x, value: {}, unit: kWh, level: document}}",
                    100 + m * 13 + i
                ),
            ];
            if m == 7 {
                facts.push(format!(
                    "{{key: grundgebuehr_x, value: {}, unit: EUR, level: document}}",
                    money(600 + i as i64)
                ));
            }
            let text = sheet(
                &id,
                vault,
                "invoice",
                &subj,
                stype,
                None,
                &facts,
                &[format!(
                    "{{date: {y}-{month:02}-28, what: Pay invoice, done: {}}}",
                    m + 2 < invoices
                )],
            );
            std::fs::write(
                root.join(vault).join("akten").join(format!("{id}.md")),
                text,
            )
            .unwrap();
            written += 1;
        }
    }
    assert_eq!(written, SHEETS);
    // The inbox: scans of 4 to 20 KB with pseudo-random bytes.
    let inbox = root.join("eingang");
    std::fs::create_dir_all(&inbox).unwrap();
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    for n in 0..INBOX_FILES {
        let len = 4_096 + (n * 977) % 16_384;
        let mut bytes = Vec::with_capacity(len);
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            bytes.push((x >> 24) as u8);
        }
        let name = format!("2026-{:02}-{:02}-scan-{n:04}.jpg", 1 + n % 12, 1 + n % 28);
        std::fs::write(inbox.join(name), bytes).unwrap();
    }
}
