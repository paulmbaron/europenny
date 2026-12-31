//! Bank bookings into the store, two ways: a CSV export of any bank through
//! a profile the session writes and the tool dry-runs, or a booking list
//! the session read from a statement (PDF, screenshot, paper) that the tool
//! balances and matches against the store.
//!
//! The session reads; the tool checks and stores. Every write runs its
//! check first, takes the data folder's write lock, writes only below
//! `<data>/_europenny/` and leaves a line in the run log. Account numbers
//! are never shown in full.
//!
//! A session never retires a booking: `booking_retire`, `booking_restore`
//! and `held_accept` are the person's own commands (full profile only),
//! and `bank_status` shows what is held, retired and proven.

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use europenny_bank::ids::mark;
use europenny_bank::matching::same_account;
use europenny_bank::{
    Balance, BankError, BankStatus, BookingCandidate, BookingDetail, CsvDryRun, Date,
    EUROPENNY_DIR, HeldAccepted, Probe, Profile, ProfileCheck, ProfileOutcome, ReadCounts,
    ReadImport, RetiredBooking, RunningBalance, SCHEMA_VERSION, SourceReport, StatementCheck,
    StatementWritten, Store, check_profile_text, csv_dry_run, csv_report, import_log_detail,
    mask_numbers, named_profile, parse_csv_lenient, parse_statement_draft, probe,
    profile_name_problem, render_report, statement_dry_run, statement_report, stored_profiles,
    write_profile,
};
use europenny_intake::{
    JournalEntry, JournalLock, canonical_inside, journal_warning, plain_segments,
};
use serde::Deserialize;
use serde_json::json;

use crate::context::{BankState, Ctx, display};
use crate::text::{money, one_line, short};
use crate::tools::{Format, MAX_ARG_CHARS, ToolDef, format_of, schema, to_json};

/// Longest profile TOML a tool takes.
pub(crate) const MAX_PROFILE_CHARS: usize = 8_000;

/// The procedure, for `statement_guide`. Kept under 3,000 characters.
const GUIDE: &str = "europenny bank bookings: you read the file; the tool checks and stores it.

A CSV export of any bank
1. statement_probe with the file (inbox path as inbox lists it, or a path in the data folder).
2. profile_check with profile set to an installed name below. It fits when no row is refused and dates and sums look right.
3. Else write a profile (TOML below) and profile_check it with profile_toml until no row is refused, debits are negative and every kind label is mapped. Show the person dates, sums, accounts and the running balance line.
4. profile_write with name, the same profile_toml and file.
5. bank_import with file and profile name. Importing twice stores nothing twice.

Profile TOML
name; delimiter; skip_lines; date_format (dd.mm.yyyy ...); encoding (utf-8, windows-1252, iso-8859-1); currency (required, ISO code); default_account (the IBAN or account number, at least 6 digits; required when no account_id column); order = oldest_first or newest_first; status_column with pending_values = [\"...\"] (cells that mean not yet booked: those rows are never stored); redate_days (days a pending booking may move when booked, default 7); date_order_confirmed = true only after you checked the raw rows when profile_check says day and month may be swapped
[amount] decimal_separator (required), thousands_separator, sign = \"negative_is_debit\" or \"positive_is_debit\"
[columns] booking_date, amount, payee (required); value_date, purpose, iban, kind, account_id, account_name, balance (balance after the row), bank_id (the bank's own transaction id, one per booking; never a mandate or end-to-end reference)
[kinds] \"bank label\" = card, direct_debit, transfer, standing_order, credit, interest, refund, cash, returned_debit or other

A statement without a CSV export (PDF, screenshot, paper) is not yet supported: its bookings cannot be checked against the store safely. Meanwhile ask the person to download a CSV export of the same period from the bank's site, then follow the steps above.
Export rows the store cannot take safely are held, not lost (also a row that is probably a stored booking under another date or wording); bank_status lists them for the person. The import says per account how the file compares with what is stored; a file that reads the same dates differently is refused.

A value you cannot read: ask the person, never guess.";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuideArgs {
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProbeArgs {
    file: String,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileCheckArgs {
    file: String,
    profile: Option<String>,
    profile_toml: Option<String>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileWriteArgs {
    name: String,
    profile_toml: String,
    file: String,
    replace: Option<bool>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportArgs {
    file: String,
    profile: String,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftArgs {
    draft: String,
    format: Option<String>,
}

pub(crate) fn definitions() -> Vec<ToolDef> {
    let file = json!({"type": "string", "maxLength": MAX_ARG_CHARS, "description": "The file: its path in the inbox as inbox lists it, or its path inside the data folder."});
    let toml = json!({"type": "string", "maxLength": MAX_PROFILE_CHARS, "description": "The profile as TOML (see statement_guide)."});
    let draft = json!({"type": "string", "maxLength": crate::intake::MAX_DRAFT_CHARS, "description": "The booking list as TOML (see statement_guide)."});
    vec![
        ToolDef {
            name: "statement_guide",
            description: "Read this first to bring bank bookings into the store: a CSV export through a profile, the order of calls and the profile format. Lists the known profiles. Statements without a CSV export are not yet supported.",
            input_schema: schema(json!({}), &[]),
            read_only: true,
        },
        ToolDef {
            name: "statement_probe",
            description: "Look at a bank export before writing a profile: encoding, byte order mark, line ending, delimiter candidates with counts, the likely header line and its columns, and the first lines (numbers masked). Interprets nothing else. Writes nothing.",
            input_schema: schema(json!({"file": file}), &["file"]),
            read_only: true,
        },
        ToolDef {
            name: "profile_check",
            description: "Dry-run an import of a CSV file with a profile: give either profile (a known name) or profile_toml (your draft). Reports rows read, rows refused with line and reason, date range, debit and credit sums, kind labels the profile does not map, accounts, a few rows as read, and how many rows the store already holds and how many would be new. Writes nothing. Repeat until nothing is refused and the sums match the export.",
            input_schema: schema(
                json!({
                    "file": file,
                    "profile": {"type": "string", "maxLength": MAX_ARG_CHARS, "description": "An installed profile name."},
                    "profile_toml": toml,
                }),
                &["file"],
            ),
            read_only: true,
        },
        ToolDef {
            name: "profile_write",
            description: "Store a profile that profile_check passed, as <data>/_europenny/profiles/<name>.toml, so bank_import can use it by name now and later. It is checked again on the file and refused when a row is refused. name: lowercase letters, digits and hyphens, equal to the TOML's name. A different stored profile of that name is replaced only with replace: true, after the person agreed.",
            input_schema: schema(
                json!({
                    "name": {"type": "string", "maxLength": MAX_ARG_CHARS, "description": "The profile's name, for example musterbank-nord-giro."},
                    "profile_toml": toml,
                    "file": file,
                    "replace": {"type": "boolean", "description": "Replace a different stored profile of this name."},
                }),
                &["name", "profile_toml", "file"],
            ),
            read_only: false,
        },
        ToolDef {
            name: "bank_import",
            description: "Import a CSV export into the bank store with a profile installed in the data folder (by name). Rows already stored, by CSV or from a statement, are not stored again, so importing twice is harmless. Run profile_check first; a file the profile does not read completely is refused.",
            input_schema: schema(
                json!({
                    "file": file,
                    "profile": {"type": "string", "maxLength": MAX_ARG_CHARS, "description": "An installed profile name."},
                }),
                &["file", "profile"],
            ),
            read_only: false,
        },
        ToolDef {
            name: "bookings_check",
            description: "Check a booking list you read from a statement (TOML, see statement_guide) before storing it: opening balance plus bookings equals closing balance (else the difference in cents), every date in the period, duplicates in the list, bookings the store already holds (by CSV or an earlier statement), and continuity with the account's previous statement. Writes nothing. Fix every error; tell the person the warnings.",
            input_schema: schema(json!({"draft": draft}), &["draft"]),
            read_only: true,
        },
        ToolDef {
            name: "bookings_write",
            description: "Store a booking list that bookings_check passed: the statement and its new bookings, all or nothing, with the statement file as their source. Bookings the store already holds are not stored again; no stored booking is ever removed. A list without printed balances is stored as not balance-checked for its period.",
            input_schema: schema(json!({"draft": draft}), &["draft"]),
            read_only: false,
        },
        ToolDef {
            name: "bank_status",
            description: "What the bank store holds, per account (numbers masked): per stretch of days what is known (proven: between bank balances that add up over the stored bookings; exported; unproven; legacy; gap) and the intervals whose balances do not add up, where the data ends, held export rows, bookings the person retired, the statements stored. With booking: one booking and all its sources. Writes nothing.",
            input_schema: schema(
                json!({"booking": {"type": "string", "maxLength": MAX_ARG_CHARS, "description": "A booking id: show it with its sources."}}),
                &[],
            ),
            read_only: true,
        },
        ToolDef {
            name: "booking_retire",
            description: "Retire a stored booking: kept with the reason, no longer counted. Only on the person's explicit word for that booking, never on your own judgement or to make a statement fit. A booking that a balance-checked statement has as a line cannot be retired. booking_restore undoes it.",
            input_schema: schema(
                json!({
                    "id": {"type": "string", "maxLength": MAX_ARG_CHARS, "description": "The booking id."},
                    "reason": {"type": "string", "maxLength": MAX_ARG_CHARS, "description": "The person's words for why it is wrong."},
                }),
                &["id", "reason"],
            ),
            read_only: false,
        },
        ToolDef {
            name: "booking_restore",
            description: "Undo booking_retire on the person's word: the booking counts again. Refused where a balance-checked statement adds up without it.",
            input_schema: schema(
                json!({"id": {"type": "string", "maxLength": MAX_ARG_CHARS, "description": "The retired booking's id."}}),
                &["id"],
            ),
            read_only: false,
        },
        ToolDef {
            name: "held_accept",
            description: "Store a held export row (bank_status lists them) on the person's explicit word for that row. The balance-checked statement whose period it falls in then is no longer balance-checked: its proven sum no longer holds.",
            input_schema: schema(
                json!({"id": {"type": "integer", "minimum": 1, "description": "The held row's number from bank_status."}}),
                &["id"],
            ),
            read_only: false,
        },
    ]
}

/// Why the bank store at `db` may not be written by a tool: it must be a
/// file directly in `<data>/_europenny/`. A decision on the path strings
/// alone.
pub(crate) fn store_path_problem(data_dir: &Path, db: &Path) -> Option<String> {
    fn plain(p: &Path) -> Vec<Component<'_>> {
        p.components()
            .filter(|c| !matches!(c, Component::CurDir))
            .collect()
    }
    let inside = db.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        !n.is_empty() && n != "." && n != ".."
    }) && db
        .parent()
        .is_some_and(|p| plain(p) == plain(&data_dir.join(EUROPENNY_DIR)));
    (!inside).then(|| {
        format!(
            "the bank store {} is not in {}/{EUROPENNY_DIR}/; tools write only there (import with `europenny bank import --db` instead)",
            display(db),
            display(data_dir)
        )
    })
}

/// Why a path the session named may not be read: nothing under
/// `<data>/_europenny/` (the store, profiles, run log) is read by a tool.
/// A decision on the path's segments alone, case ignored.
pub fn reserved_path_problem(segs: &[String]) -> Option<String> {
    segs.first()
        .filter(|s| s.eq_ignore_ascii_case(EUROPENNY_DIR))
        .map(|_| format!("{EUROPENNY_DIR}/ holds europenny's own files; tools do not read them"))
}

/// Whether `rel`, a path relative to the data folder, lies in the inbox
/// `inbox` (also relative). A decision on the strings alone, case ignored.
pub fn in_inbox(rel: &str, inbox: &str) -> bool {
    let segs = |s: &str| -> Vec<String> {
        s.split(['/', '\\'])
            .filter(|x| !x.is_empty() && *x != ".")
            .map(str::to_lowercase)
            .collect()
    };
    let (r, i) = (segs(rel), segs(inbox));
    !i.is_empty() && r.len() > i.len() && r[..i.len()] == i[..]
}

/// A file the session named: in the inbox first, else in the data folder.
/// Returns its canonical path and its path relative to the data folder.
fn resolve_file(ctx: &Ctx<'_>, given: &str) -> Result<(PathBuf, String), String> {
    let segs = plain_segments(given)?;
    if let Some(p) = reserved_path_problem(&segs) {
        return Err(p);
    }
    let data = &ctx.settings.data_dir;
    let root =
        std::fs::canonicalize(data).map_err(|e| format!("data folder {}: {e}", display(data)))?;
    let rel: PathBuf = segs.iter().collect();
    let inbox = &ctx.settings.inbox_dir;
    let mut candidates = [data.join(inbox).join(&rel), data.join(&rel)];
    // A path as the listing shows it is that file, not one in a folder of
    // the inbox that is called like the inbox.
    if in_inbox(given, inbox) {
        candidates.reverse();
    }
    let Some(found) = candidates.iter().find(|p| p.is_file()) else {
        return Err(format!(
            "no file {:?} in the inbox or the data folder",
            short(given, 120)
        ));
    };
    let canon = canonical_inside(&root, found)?;
    let rel = canon
        .strip_prefix(&root)
        .map_err(|_| format!("{} lies outside the data folder", display(found)))?
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    if europenny_facts::in_own_folder(&rel) {
        return Err(format!(
            "{rel} is in the own folder of a europenny (_europenny); nothing in one is read here"
        ));
    }
    Ok((canon, rel))
}

/// The bytes of a file the session named, refused above the size limit.
fn read_file(ctx: &Ctx<'_>, given: &str) -> Result<(Vec<u8>, String), String> {
    let (path, rel) = resolve_file(ctx, given)?;
    let max = ctx.settings.max_original_mb.saturating_mul(1024 * 1024);
    let len = std::fs::metadata(&path)
        .map_err(|e| format!("{rel}: {e}"))?
        .len();
    if len > max {
        return Err(format!(
            "{rel} has {len} bytes; at most {} MB are read",
            ctx.settings.max_original_mb
        ));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{rel}: {e}"))?;
    Ok((bytes, rel))
}

/// The store for a check, opened the way every reading tool opens it
/// ([`Ctx::bank`]); none when nothing was imported yet.
fn existing_store(ctx: &Ctx<'_>) -> Result<Option<Store>, String> {
    Ok(match ctx.bank()? {
        BankState::Missing(_) => None,
        BankState::Open(b) => Some(b.store),
    })
}

/// The store for writing, under the held lock: `<data>/_europenny/` is
/// created when missing (never through a link), then the store is opened or
/// created.
pub(crate) fn store_for_writing(ctx: &Ctx<'_>) -> Result<Store, String> {
    let s = ctx.settings;
    if let Some(p) = store_path_problem(&s.data_dir, &s.db_path) {
        return Err(p);
    }
    let dir = s.data_dir.join(EUROPENNY_DIR);
    if europenny_intake::is_link(&dir) {
        return Err(format!("{} is a link; nothing is written", display(&dir)));
    }
    if !dir.is_dir() {
        std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", display(&dir)))?;
    }
    if europenny_intake::is_link(&s.db_path) {
        return Err(format!(
            "{} is a link; nothing is written",
            display(&s.db_path)
        ));
    }
    Store::open(&s.db_path)
        .map_err(|e| format!("cannot open the bank store {}: {e}", display(&s.db_path)))
}

/// The run log line for a store upgraded to this build's schema.
pub fn migrate_entry(from: i64, backup: Option<&Path>) -> JournalEntry {
    let copy = backup
        .and_then(Path::file_name)
        .map(|n| {
            format!(
                "; the file before the upgrade is kept as {}",
                n.to_string_lossy()
            )
        })
        .unwrap_or_default();
    JournalEntry::new("bank_migrate", "ok").detail(format!(
        "bank store schema {from} to {SCHEMA_VERSION}{copy}"
    ))
}

/// The run log line of the upgrade `store` made when it was opened, if it
/// made one.
pub fn migration_of(store: &Store) -> Option<JournalEntry> {
    store
        .migrated_from()
        .map(|from| migrate_entry(from, store.backup_path()))
}

/// The upgrade line, when opening for writing upgraded the store.
fn log_migration(journal: &JournalLock, store: &Store) -> Option<String> {
    migration_of(store).and_then(|entry| log(journal, &entry))
}

fn lock(ctx: &Ctx<'_>) -> Result<JournalLock, String> {
    JournalLock::acquire(&ctx.settings.data_dir).map_err(|e| e.to_string())
}

/// Append a run log line; a failure is a warning, the change stands.
fn log(journal: &JournalLock, entry: &JournalEntry) -> Option<String> {
    journal
        .append(entry)
        .err()
        .map(|e| journal_warning(&entry.op, &e))
}

fn file_name(rel: &str) -> String {
    rel.rsplit('/').next().unwrap_or(rel).to_string()
}

fn known_profiles(ctx: &Ctx<'_>) -> String {
    let all = stored_profiles(&ctx.settings.data_dir);
    if all.is_empty() {
        "none; the person installs one with `europenny bank profile-install` (examples in the repository's profiles/ folder), or write one".to_string()
    } else {
        all.join(", ")
    }
}

pub(crate) fn statement_guide(ctx: &Ctx<'_>, a: GuideArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let profiles = known_profiles(ctx);
    match format {
        Format::Json => to_json(&json!({"guide": GUIDE, "profiles": profiles})),
        Format::Text => Ok(format!("{GUIDE}\n\nInstalled profiles: {profiles}\n")),
    }
}

pub(crate) fn statement_probe(ctx: &Ctx<'_>, a: ProbeArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let (bytes, rel) = read_file(ctx, &a.file)?;
    let p = probe(&bytes);
    match format {
        Format::Json => to_json(&json!({"file": rel, "probe": p})),
        Format::Text => Ok(render_probe(&p, &rel)),
    }
}

fn delimiter_name(c: char) -> String {
    match c {
        '\t' => "tab".to_string(),
        c => format!("{c:?}"),
    }
}

/// The probe as text, for the tool and `europenny bank probe`.
pub fn render_probe(p: &Probe, file: &str) -> String {
    let mut s = format!(
        "{}: encoding {}{}, line ending {}, {} lines\n",
        one_line(file),
        p.encoding,
        if p.bom { " with BOM" } else { "" },
        p.line_ending,
        p.total_lines
    );
    match p.profile_encoding {
        Some(e) => {
            let _ = writeln!(s, "profile: encoding = \"{}\"", e.as_str());
        }
        None => s.push_str(
            "profile: a profile cannot read this encoding; export the file again as CSV in UTF-8 or ANSI\n",
        ),
    }
    if p.delimiters.is_empty() {
        s.push_str("delimiters: none splits the lines\n");
    } else {
        let list: Vec<String> = p
            .delimiters
            .iter()
            .map(|d| {
                format!(
                    "{} in {} lines, {} fields in {}",
                    delimiter_name(d.delimiter),
                    d.lines_with,
                    d.modal_fields,
                    d.lines_at_modal
                )
            })
            .collect();
        let _ = writeln!(s, "delimiters: {}", list.join("; "));
    }
    if let (Some(d), Some(h), Some(skip)) = (p.likely_delimiter, p.header_line, p.skip_lines) {
        let _ = writeln!(
            s,
            "likely: delimiter = {}, header on line {h} (skip_lines = {skip})",
            delimiter_name(d)
        );
        let _ = writeln!(
            s,
            "columns: {}",
            p.columns
                .iter()
                .map(|c| one_line(c))
                .collect::<Vec<_>>()
                .join(" | ")
        );
    } else {
        s.push_str("likely: no header line found\n");
    }
    let _ = writeln!(s, "first {} lines, numbers masked:", p.lines.len());
    for (i, l) in p.lines.iter().enumerate() {
        let _ = writeln!(s, "{:>3}: {}", i + 1, one_line(l));
    }
    s
}

pub(crate) fn profile_check(ctx: &Ctx<'_>, a: ProfileCheckArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let (profile, drafted) = match (a.profile.as_deref(), a.profile_toml.as_deref()) {
        (Some(name), None) => (
            named_profile(name, Some(&ctx.settings.data_dir)).map_err(|e| e.to_string())?,
            false,
        ),
        (None, Some(toml)) => (
            Profile::from_toml_str(toml).map_err(|e| {
                format!(
                    "the profile does not load: {}",
                    mask_numbers(&e.to_string())
                )
            })?,
            true,
        ),
        _ => return Err("give either profile (a known name) or profile_toml (a draft)".into()),
    };
    let (bytes, rel) = read_file(ctx, &a.file)?;
    let store = existing_store(ctx)?;
    let today = Date::parse_iso(&ctx.today.to_string()).ok();
    // One run: the import itself on a copy of the store; the verdict,
    // the JSON and every note come from it.
    let dry = csv_dry_run(
        &bytes,
        &profile,
        store.as_ref(),
        &file_name(&rel),
        &ctx.now,
        today,
        false,
    )
    .map_err(|e| e.to_string())?;
    let name_problem = if drafted {
        profile_name_problem(&profile.name)
    } else {
        None
    };
    let profile_refusal = dry.profile_refusal(&profile, &rel);
    match format {
        Format::Json => to_json(&json!({
            "file": rel,
            "report": dry.report,
            "check": dry.check,
            "imports_cleanly": dry.imports_cleanly(),
            "date_swap_likely": dry.date_swap_likely,
            "profile_write_refuses": profile_refusal,
            "name_problem": name_problem,
        })),
        Format::Text => {
            let mut s = render_dry_run(&dry, &profile, &rel);
            if let Some(p) = name_problem {
                let _ = writeln!(s, "name: profile_write will refuse it: {p}");
            }
            Ok(s)
        }
    }
}

/// The dry run of a CSV import as text, for `profile_check` and
/// `europenny bank profile-check`: the import report (`docs/MONEY.md`)
/// under the heading "dry run", then what the profile read and the
/// verdict, both from the one run.
pub fn render_dry_run(dry: &CsvDryRun, profile: &Profile, file: &str) -> String {
    let mut s = dry.report.as_ref().map(render_report).unwrap_or_default();
    s.push_str(&render_profile_check(&dry.check, file));
    if dry.check.file_error.is_some() {
        s.push_str("verdict: fix the profile (delimiter, skip_lines, column names, encoding) and check again\n");
    } else if dry.imports_cleanly() {
        s.push_str("verdict: the profile reads the whole file; the import would store it\n");
    } else if dry.check.rows_parsed == 0 {
        s.push_str("verdict: not yet; the profile reads no row\n");
    } else {
        s.push_str("verdict: not yet; the import would be refused (see outcome)\n");
    }
    if let Some(p) = dry.profile_refusal(profile, file)
        && dry.imports_cleanly()
    {
        let _ = writeln!(s, "profile: profile_write refuses it: {}", one_line(&p));
    }
    s
}

/// What a profile read of a file, as text: rows and refusals, sums,
/// unmapped labels, sample rows. The notes and the verdict are the dry
/// run's ([`render_dry_run`]).
pub fn render_profile_check(c: &ProfileCheck, file: &str) -> String {
    let mut s = format!("profile {} on {}: ", one_line(&c.profile), one_line(file));
    if let Some(e) = &c.file_error {
        let _ = writeln!(s, "the file is not read: {}", one_line(e));
        return s;
    }
    let _ = writeln!(
        s,
        "{} rows read, {} refused",
        c.rows_parsed, c.refused_count
    );
    for r in &c.refused {
        let _ = writeln!(s, "  refused line {}: {}", r.line, one_line(&r.reason));
    }
    if c.refused_count > c.refused.len() {
        let _ = writeln!(s, "  and {} more", c.refused_count - c.refused.len());
    }
    let _ = writeln!(
        s,
        "debits: {}, sum {} {}; credits: {}, sum {} {}",
        c.debits,
        money(c.debits_minor, &c.currency),
        c.currency,
        c.credits,
        money(c.credits_minor, &c.currency),
        c.currency
    );
    if !c.unmapped_labels.is_empty() {
        let list: Vec<String> = c
            .unmapped_labels
            .iter()
            .map(|(l, n)| format!("{:?} {n}", one_line(l)))
            .collect();
        let _ = writeln!(
            s,
            "kind labels not mapped (stored as other; add them to the profile's [kinds]): {}",
            list.join(", ")
        );
    }
    for r in &c.sample {
        let _ = writeln!(
            s,
            "  line {}: {} {} ({}) {} {} | {}",
            r.line,
            r.date,
            money(r.amount_minor, &c.currency),
            if r.amount_minor < 0 {
                "debit"
            } else {
                "credit"
            },
            r.kind.as_str(),
            short(&r.payee, 40),
            short(r.purpose.as_deref().unwrap_or(""), 60)
        );
        let _ = writeln!(s, "    as in the file: {}", short(&one_line(&r.raw), 200));
    }
    s
}

pub(crate) fn profile_write(ctx: &Ctx<'_>, a: ProfileWriteArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let name = a.name.trim();
    let profile =
        check_profile_text(name, &a.profile_toml).map_err(|e| mask_numbers(&e.to_string()))?;
    let (bytes, rel) = read_file(ctx, &a.file)?;
    // Every check of the import, on an empty store: the profile, not the
    // store, is on trial.
    let today = Date::parse_iso(&ctx.today.to_string()).ok();
    let dry = csv_dry_run(
        &bytes,
        &profile,
        None,
        &file_name(&rel),
        &ctx.now,
        today,
        false,
    )
    .map_err(|e| e.to_string())?;
    if let Some(p) = dry.profile_refusal(&profile, &rel) {
        return Err(format!("the profile was not stored: {p}"));
    }
    let check = dry.check;
    let journal = lock(ctx)?;
    let written = write_profile(
        &ctx.settings.data_dir,
        name,
        &a.profile_toml,
        a.replace.unwrap_or(false),
    )
    .map_err(|e| e.to_string())?;
    let outcome = match written.outcome {
        ProfileOutcome::Created => "created",
        ProfileOutcome::Replaced => "replaced",
        ProfileOutcome::Unchanged => "unchanged",
    };
    let warning = (written.outcome != ProfileOutcome::Unchanged)
        .then(|| {
            log(
                &journal,
                &JournalEntry::new("profile_write", "ok")
                    .id(name.to_string())
                    .path(written.path.clone(), written.sha256.clone())
                    .detail(format!(
                        "{outcome}; checked on {}: {} rows",
                        file_name(&rel),
                        check.rows_parsed
                    )),
            )
        })
        .flatten();
    match format {
        Format::Json => to_json(&json!({
            "written": written,
            "rows_checked": check.rows_parsed,
            "warnings": warning.iter().collect::<Vec<_>>(),
        })),
        Format::Text => {
            let mut s = format!(
                "profile {name} {outcome} at {}; checked on {rel}: {} rows\nnext: bank_import with file and profile {name}\n",
                written.path, check.rows_parsed
            );
            if let Some(w) = warning {
                let _ = writeln!(s, "warning: {}", one_line(&w));
            }
            Ok(s)
        }
    }
}

pub(crate) fn bank_import(ctx: &Ctx<'_>, a: ImportArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    if let Some(p) = store_path_problem(&ctx.settings.data_dir, &ctx.settings.db_path) {
        return Err(p);
    }
    let profile =
        named_profile(&a.profile, Some(&ctx.settings.data_dir)).map_err(|e| e.to_string())?;
    let (bytes, rel) = read_file(ctx, &a.file)?;
    // A parse error quotes the line, account number included: masked.
    let read = parse_csv_lenient(&bytes, &profile).map_err(|e| {
        format!(
            "nothing was imported: profile {} does not read {rel}: {}; run profile_check",
            profile.name,
            one_line(&mask_numbers(&e.to_string()))
        )
    })?;
    let name = file_name(&rel);
    let journal = lock(ctx)?;
    let mut store = store_for_writing(ctx)?;
    let migrated = log_migration(&journal, &store);
    // Rows, sources, coverage and the profile's kind mapping of stored
    // rows: one transaction, all or nothing.
    let sha = europenny_facts::sha256_hex(&bytes);
    let today = Date::parse_iso(&ctx.today.to_string()).ok();
    let result = store.import_read(&ReadImport {
        read: &read,
        file: &name,
        sha256: &sha,
        profile: &profile,
        now: &ctx.now,
        today,
        accept_mismatch: false,
    });
    ctx.cache.invalidate();
    let report = match result {
        Ok(r) => r,
        // Refused: the report, with every refusal under its outcome.
        Err(BankError::ImportRefused(r)) => {
            let source = csv_report(&r, ReadCounts::of(&read), &sha, &profile.name, false);
            return Err(format!(
                "nothing was imported (see outcome)\n{}",
                render_report(&source)
            ));
        }
        Err(e) => {
            let e = e.to_string();
            return Err(if e.starts_with("nothing was imported") {
                e
            } else {
                format!("nothing was imported: {e}")
            });
        }
    };
    let source = csv_report(&report, ReadCounts::of(&read), &sha, &profile.name, false);
    let warning = log(
        &journal,
        &JournalEntry::new("bank_import", "ok")
            .id(name.clone())
            .path(rel.clone(), europenny_facts::sha256_hex(&bytes))
            .detail(import_log_detail(&report)),
    );
    drop(journal);
    crate::handed::described(&ctx.settings.data_dir, &rel, true);
    match format {
        Format::Json => to_json(&json!({
            "report": source,
            "held": report.held,
            "warnings": migrated.iter().chain(warning.iter()).collect::<Vec<_>>(),
        })),
        Format::Text => {
            let mut s = render_report(&source);
            for w in migrated.iter().chain(warning.iter()) {
                let _ = writeln!(s, "warning: {}", one_line(w));
            }
            Ok(s)
        }
    }
}

/// The running balance check of an export in `currency` as text lines.
pub fn render_running(r: &RunningBalance, currency: &str) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "{}", one_line(&r.note));
    for b in &r.breaks {
        let _ = writeln!(
            s,
            "  line {} ({}): expected {}, printed {}, difference {}",
            b.line,
            b.date,
            money(b.expected_minor, currency),
            money(b.found_minor, currency),
            money(b.difference_minor, currency)
        );
    }
    if r.break_count > r.breaks.len() {
        let _ = writeln!(s, "  and {} more breaks", r.break_count - r.breaks.len());
    }
    s
}

/// A statement's source file: its path relative to the data folder and
/// its SHA-256, or why it is not there.
type Source = Result<(String, String), String>;

/// The draft parsed and its source file looked up in the data folder.
fn draft_and_source(
    ctx: &Ctx<'_>,
    text: &str,
) -> Result<(europenny_bank::StatementDraft, Source), String> {
    let draft = parse_statement_draft(text).map_err(|e| mask_numbers(&e.to_string()))?;
    match resolve_file(ctx, &draft.source) {
        Ok((path, rel)) => {
            let bytes = std::fs::read(&path).map_err(|e| format!("{rel}: {e}"))?;
            let sha = europenny_facts::sha256_hex(&bytes);
            Ok((draft, Ok((rel, sha))))
        }
        Err(e) => Ok((draft, Err(format!("source: {e}")))),
    }
}

/// The line for a statement source still in the inbox: the bookings must
/// point at the file where it stays.
fn inbox_source(ctx: &Ctx<'_>, rel: &str) -> Option<String> {
    in_inbox(rel, &ctx.settings.inbox_dir).then(|| {
        format!("source: {rel} is still in the inbox; file it first, then give the filed path")
    })
}

pub(crate) fn bookings_check(ctx: &Ctx<'_>, a: DraftArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let (draft, source) = draft_and_source(ctx, &a.draft)?;
    let store = existing_store(ctx)?;
    let (file, sha, refusal) = match source {
        Err(m) => (draft.source.clone(), None, Some(m)),
        Ok((rel, sha)) => {
            let refusal = inbox_source(ctx, &rel);
            (rel, Some(sha), refusal)
        }
    };
    // One run: the write itself on a copy of the store.
    let mut dry = statement_dry_run(
        &draft,
        store.as_ref(),
        &file,
        sha.as_deref(),
        &ctx.now,
        false,
    )
    .map_err(|e| e.to_string())?;
    // The source checks bookings_write makes before the store.
    if let Some(r) = refusal {
        dry.report.add_refusal(r);
    }
    let can_write = dry.report.outcome.stores();
    match format {
        Format::Json => {
            to_json(&json!({"report": dry.report, "check": dry.check, "can_write": can_write}))
        }
        Format::Text => Ok(render_statement_dry_run(&dry.report, &dry.check)),
    }
}

/// The dry run of a statement's booking list as text, for
/// `bookings_check` and `europenny bank bookings-check`: the import report
/// (`docs/MONEY.md`) under the heading "dry run", then the check, and the
/// verdict from the report's outcome.
pub fn render_statement_dry_run(report: &SourceReport, c: &StatementCheck) -> String {
    let mut s = render_report(report);
    s.push_str(&render_statement_check(c));
    s.push_str(if report.outcome.stores() {
        "verdict: can be stored with bookings_write\n"
    } else {
        "verdict: not storable; fix what the outcome names and check again\n"
    });
    s
}

fn balance_line(b: &Balance, currency: &str) -> String {
    match b {
        Balance::Checked => "balance: the bookings add up to the printed balances".to_string(),
        Balance::Off { difference_minor } => format!(
            "balance: DOES NOT ADD UP, difference {difference_minor} minor units ({})",
            money(*difference_minor, currency)
        ),
        Balance::NotChecked { reason } => format!("balance: not checked: {}", one_line(reason)),
    }
}

/// A stored booking offered as the match of a line, or not on the
/// statement: id, date, amount, texts (masked), source.
fn candidate_line(k: &BookingCandidate, currency: &str) -> String {
    format!(
        "{} {} {} {} | {} (from {})",
        mark(&k.id),
        k.date,
        money(k.amount_minor, currency),
        short(&k.counterparty, 40),
        short(k.purpose.as_deref().unwrap_or(""), 60),
        one_line(&k.source_file)
    )
}

/// A statement check as text, for the tool and `europenny bank bookings-check`.
pub fn render_statement_check(c: &StatementCheck) -> String {
    let mut s = format!(
        "statement {} {} to {}: {} bookings, debits {} {cur}, credits {} {cur}\n",
        one_line(&c.account_shown),
        c.from,
        c.to,
        c.bookings,
        money(c.debits_minor, &c.currency),
        money(c.credits_minor, &c.currency),
        cur = c.currency
    );
    if !c.account_note.is_empty() {
        let _ = writeln!(s, "account: {}", one_line(&c.account_note));
    }
    let _ = writeln!(s, "{}", balance_line(&c.balance, &c.currency));
    let _ = writeln!(
        s,
        "balances by {}; printed at: {}",
        c.balance_by.as_str(),
        c.balances_at
            .as_deref()
            .map_or("not stated".to_string(), one_line)
    );
    let _ = writeln!(
        s,
        "already stored: {}; new: {}",
        c.already_stored_count, c.new_count
    );
    for k in &c.already_stored {
        let _ = writeln!(
            s,
            "  booking {} is stored as {} (from {})",
            k.n,
            mark(&k.id),
            one_line(&k.source_file)
        );
    }
    if c.already_stored_count > c.already_stored.len() {
        let _ = writeln!(
            s,
            "  and {} more",
            c.already_stored_count - c.already_stored.len()
        );
    }
    for u in &c.undecided {
        let _ = writeln!(s, "  undecided: booking {} is probably one of:", u.n);
        for k in &u.candidates {
            let _ = writeln!(s, "    {}", candidate_line(k, &c.currency));
        }
    }
    for k in &c.not_on_statement {
        let _ = writeln!(
            s,
            "  not on the statement: {}",
            candidate_line(k, &c.currency)
        );
    }
    if c.not_on_statement_count > c.not_on_statement.len() {
        let _ = writeln!(
            s,
            "  and {} more not on the statement",
            c.not_on_statement_count - c.not_on_statement.len()
        );
    }
    for e in &c.errors {
        let _ = writeln!(s, "error: {}", one_line(e));
    }
    for w in &c.warnings {
        let _ = writeln!(s, "warning: {}", one_line(w));
    }
    s
}

pub(crate) fn bookings_write(ctx: &Ctx<'_>, a: DraftArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    if let Some(p) = store_path_problem(&ctx.settings.data_dir, &ctx.settings.db_path) {
        return Err(p);
    }
    let (draft, source) = draft_and_source(ctx, &a.draft)?;
    let (rel, sha) = source.map_err(|e| format!("nothing was stored: {e}"))?;
    if let Some(e) = inbox_source(ctx, &rel) {
        return Err(format!("nothing was stored: {e}"));
    }
    let journal = lock(ctx)?;
    let mut store = store_for_writing(ctx)?;
    let migrated = log_migration(&journal, &store);
    let result = store.write_statement(&draft, Some(&sha), &ctx.now);
    ctx.cache.invalidate();
    let w = result.map_err(|e| e.to_string())?;
    let report = statement_report(&w, &rel, Some(&sha), false);
    let warning = log(
        &journal,
        &JournalEntry::new("bookings_write", "ok")
            .id(format!("statement-{}", w.statement_id))
            .path(rel, sha)
            .detail(written_detail(&w)),
    );
    match format {
        Format::Json => to_json(&json!({
            "report": report,
            "statement_id": w.statement_id,
            "imported": w.imported,
            "already_stored": w.already_stored,
            "balance_checked": w.balance_checked,
            "check": w.check,
            "warnings": migrated.iter().chain(warning.iter()).collect::<Vec<_>>(),
        })),
        Format::Text => {
            let mut s = render_report(&report);
            s.push_str(&render_written(&w, warning.as_deref()));
            if let Some(m) = migrated {
                let _ = writeln!(s, "warning: {}", one_line(&m));
            }
            Ok(s)
        }
    }
}

fn written_detail(w: &StatementWritten) -> String {
    format!(
        "{} {} to {}: {} new, {} already stored, {}",
        w.check.account_shown,
        w.check.from,
        w.check.to,
        w.imported,
        w.already_stored,
        if w.balance_checked {
            "balance-checked"
        } else {
            "not balance-checked"
        }
    )
}

/// A stored statement as text, for the tool and `europenny bank bookings-write`.
pub fn render_written(w: &StatementWritten, warning: Option<&str>) -> String {
    let mut s = format!("stored statement {}\n", one_line(&written_detail(w)));
    if !w.balance_checked {
        let _ = writeln!(
            s,
            "not balance-checked: missing or stopped payments on this account are not reported for {} to {}",
            w.check.from, w.check.to
        );
    }
    for x in &w.check.warnings {
        let _ = writeln!(s, "warning: {}", one_line(x));
    }
    if let Some(x) = warning {
        let _ = writeln!(s, "warning: {}", one_line(x));
    }
    s
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetireArgs {
    id: String,
    reason: String,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreArgs {
    id: String,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HeldAcceptArgs {
    id: i64,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatusArgs {
    booking: Option<String>,
    format: Option<String>,
}

/// Run one attended change on the store under the lock and log it: the
/// person's own command, never a session's judgement.
fn attended<T>(
    ctx: &Ctx<'_>,
    change: impl FnOnce(&mut Store) -> europenny_bank::Result<T>,
    entry: impl FnOnce(&T) -> JournalEntry,
) -> Result<(T, Vec<String>), String> {
    let journal = lock(ctx)?;
    let mut store = store_for_writing(ctx)?;
    let migrated = log_migration(&journal, &store);
    let result = change(&mut store);
    ctx.cache.invalidate();
    let done =
        result.map_err(|e| format!("nothing was changed: {}", mask_numbers(&e.to_string())))?;
    let warning = log(&journal, &entry(&done));
    Ok((done, migrated.into_iter().chain(warning).collect()))
}

fn retired_line(r: &RetiredBooking) -> String {
    format!(
        "{} {} {} {} {}: {} (retired {})",
        mark(&r.id),
        one_line(&r.account_shown),
        r.date,
        money(r.amount_minor, &r.currency),
        short(&r.counterparty, 40),
        one_line(&r.reason),
        r.retired_at
    )
}

pub(crate) fn booking_retire(ctx: &Ctx<'_>, a: RetireArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let reason = a.reason.trim();
    if reason.is_empty() {
        return Err(
            "reason is empty: give the person's words for why this booking is wrong".to_string(),
        );
    }
    let (r, warnings) = attended(
        ctx,
        |s| s.retire(a.id.trim(), reason, &ctx.now),
        |r| {
            JournalEntry::new("bank_retire", "ok")
                .id(r.id.clone())
                .detail(format!(
                    "{} {} - reason: {}",
                    r.date,
                    money(r.amount_minor, &r.currency),
                    r.reason
                ))
        },
    )?;
    match format {
        Format::Json => to_json(&json!({"retired": r, "warnings": warnings})),
        Format::Text => {
            let mut s = format!(
                "retired {}\nkept in the store, no longer counted; booking_restore undoes it\n",
                retired_line(&r)
            );
            for w in warnings {
                let _ = writeln!(s, "warning: {}", one_line(&w));
            }
            Ok(s)
        }
    }
}

pub(crate) fn booking_restore(ctx: &Ctx<'_>, a: RestoreArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let (r, warnings) = attended(
        ctx,
        |s| s.restore(a.id.trim()),
        |r| {
            JournalEntry::new("bank_restore", "ok")
                .id(r.id.clone())
                .detail(format!("{} {}", r.date, money(r.amount_minor, &r.currency)))
        },
    )?;
    match format {
        Format::Json => to_json(&json!({"restored": r, "warnings": warnings})),
        Format::Text => {
            let mut s = format!(
                "restored {} {} {}; it counts again\n",
                mark(&r.id),
                r.date,
                money(r.amount_minor, &r.currency)
            );
            for w in warnings {
                let _ = writeln!(s, "warning: {}", one_line(&w));
            }
            Ok(s)
        }
    }
}

pub(crate) fn held_accept(ctx: &Ctx<'_>, a: HeldAcceptArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let (r, warnings) = attended(
        ctx,
        |s| s.accept_held(a.id, &ctx.now),
        |r| {
            JournalEntry::new("bank_accept_held", "ok")
                .id(format!("held-{}", a.id))
                .detail(format!(
                    "stored as {}; {} statement(s) no longer balance-checked",
                    r.transaction_id,
                    r.proof_broken.len()
                ))
        },
    )?;
    match format {
        Format::Json => to_json(&json!({"accepted": r, "warnings": warnings})),
        Format::Text => Ok(render_accepted(&r, &warnings)),
    }
}

/// An accepted held row as text, for the tool and `europenny bank accept-held`.
pub fn render_accepted(r: &HeldAccepted, warnings: &[String]) -> String {
    let mut s = format!("stored the held row as {}\n", mark(&r.transaction_id));
    for st in &r.proof_broken {
        let _ = writeln!(
            s,
            "statement {} ({} to {}) is no longer balance-checked: {}",
            one_line(&st.source_file),
            st.from,
            st.to,
            one_line(st.proof_broken.as_deref().unwrap_or(""))
        );
    }
    for w in warnings {
        let _ = writeln!(s, "warning: {}", one_line(w));
    }
    s
}

pub(crate) fn bank_status(ctx: &Ctx<'_>, a: StatusArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let Some(store) = existing_store(ctx)? else {
        let msg = crate::context::NO_BANK;
        return match format {
            Format::Json => to_json(&json!({"state": "no_store", "message": msg})),
            Format::Text => Ok(format!("{msg}\n")),
        };
    };
    if let Some(id) = a.booking.as_deref().map(str::trim) {
        let d = store
            .booking(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no booking {id:?}"))?;
        return match format {
            Format::Json => to_json(&d),
            Format::Text => Ok(render_booking(&d)),
        };
    }
    let st = store.status().map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&st),
        Format::Text => Ok(render_status(&st)),
    }
}

/// The files behind a stretch: the sources of the coverage intervals that
/// overlap it, as " (a.csv, b.pdf)"; empty when none (a gap, legacy).
fn stretch_sources(a: &europenny_bank::AccountStatus, st: &europenny_bank::Stretch) -> String {
    if st.basis == europenny_bank::Basis::Legacy {
        let n: usize = a
            .legacy_stretches
            .iter()
            .filter(|l| l.to >= st.from && l.from <= st.to)
            .map(|l| l.bookings)
            .sum();
        return format!(
            " ({n} booking{} imported before coverage was recorded)",
            if n == 1 { "" } else { "s" }
        );
    }
    let mut files: Vec<String> = Vec::new();
    for c in a
        .coverage
        .iter()
        .filter(|c| c.to >= st.from && c.from <= st.to)
    {
        for f in &c.sources {
            let f = one_line(f);
            if !files.contains(&f) {
                files.push(f);
            }
        }
    }
    if files.is_empty() || st.basis == europenny_bank::Basis::Gap {
        String::new()
    } else {
        format!(" ({})", files.join(", "))
    }
}

/// The store's state per account as text, for the tool and `europenny bank status`.
pub fn render_status(st: &BankStatus) -> String {
    let mut s = format!(
        "bank status: {} account(s), {} statement(s), {} held row(s), {} retired booking(s)\n",
        st.accounts.len(),
        st.statements.len(),
        st.held.len(),
        st.retired.len()
    );
    if let Some(n) = &st.upgrade_note {
        let _ = writeln!(s, "{}", one_line(n));
    }
    for a in &st.accounts {
        let _ = writeln!(
            s,
            "account {}: {} bookings, data ends {}",
            one_line(&a.account_shown),
            a.bookings,
            a.data_ends
                .map_or("nowhere (no bookings)".to_string(), |d| d.to_string())
        );
        if a.legacy {
            s.push_str("  legacy: imported before coverage was recorded; import the exports again to record it\n");
        }
        if let Some(from) = a.closed_from {
            let _ = writeln!(s, "  closed from {from} (the person's word)");
        }
        // Every stretch in date order, as the findings read it: proven
        // (between anchors that close), exported, unproven, legacy, gap.
        for st in &a.stretches {
            let _ = writeln!(
                s,
                "  {} to {}: {}{}",
                st.from,
                st.to,
                st.basis.as_str(),
                stretch_sources(a, st)
            );
        }
        for b in &a.broken {
            let _ = writeln!(s, "  {}", one_line(&b.sentence()));
        }
        if let Some(note) = &a.currency_note {
            let _ = writeln!(s, "  {}", one_line(note));
        }
        if a.anchors > 0 {
            let _ = writeln!(s, "  {} balance anchor(s) stated by the bank", a.anchors);
        }
    }
    if !st.twins.is_empty() {
        let _ = writeln!(s, "possible twins: {}", st.twins.len());
        for t in &st.twins {
            let _ = writeln!(s, "  {}", one_line(&t.sentence()));
        }
    }
    let mixed = st.accounts.iter().filter(|a| a.currency_note.is_some());
    for st in &st.statements {
        let several = mixed.clone().any(|a| same_account(&a.account, &st.account));
        let currency = several.then(|| format!(" in {}", st.currency));
        let _ = writeln!(
            s,
            "statement {}{} {} to {}: {}, {} bookings, {}",
            one_line(&st.account_shown),
            currency.unwrap_or_default(),
            st.from,
            st.to,
            if st.balance_checked {
                "balance-checked"
            } else {
                "not balance-checked"
            },
            st.bookings,
            one_line(&st.source_file)
        );
        if let Some(why) = &st.proof_broken {
            let _ = writeln!(s, "  {}", one_line(why));
        }
    }
    for h in &st.held {
        let _ = writeln!(
            s,
            "held {}: {} line {}, {} {} {} {}: {}",
            h.id,
            one_line(&h.source_file),
            h.line,
            one_line(&h.account_shown),
            h.date,
            money(h.amount_minor, &h.currency),
            short(&h.counterparty, 40),
            one_line(&h.reason)
        );
        if !h.candidates.is_empty() {
            let ids: Vec<String> = h.candidates.iter().map(|c| mark(c)).collect();
            let _ = writeln!(s, "  probably: {}", ids.join(", "));
        }
    }
    if !st.held.is_empty() {
        s.push_str("held rows are kept, not stored; accepting one is the person's own command, `europenny bank accept-held <id>`, not a session's\n");
    }
    for r in &st.retired {
        let _ = writeln!(s, "retired {}", retired_line(r));
    }
    s
}

/// One booking with its sources as text, for the tool and
/// `europenny bank status --booking`.
pub fn render_booking(d: &BookingDetail) -> String {
    let mut s = format!(
        "booking {} {}: {}{} {} {} {} | {} ({})\n",
        mark(&d.id),
        one_line(&d.account_shown),
        d.date,
        d.value_date
            .map(|v| format!(" (value {v})"))
            .unwrap_or_default(),
        money(d.amount_minor, &d.currency),
        d.currency,
        short(&d.counterparty, 40),
        short(d.purpose.as_deref().unwrap_or(""), 60),
        d.kind.as_str()
    );
    if let Some((at, why)) = &d.retired {
        let _ = writeln!(s, "retired {at}: {}", one_line(why));
    }
    if let Some(p) = &d.proven_by {
        let _ = writeln!(s, "proven by {}", one_line(&p.label()));
    }
    for x in &d.sources {
        let _ = writeln!(
            s,
            "  source {} {}{}: {}",
            x.origin,
            one_line(&x.source_file),
            x.line.map(|l| format!(" line {l}")).unwrap_or_default(),
            short(&one_line(&x.raw), 120)
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testutil::{d, fixtures};
    use crate::context::{BankCache, ServerRun, Settings, ToolProfile};
    use crate::tools::ToolOutput;
    use serde_json::{Map, Value};

    /// A temporary data folder: the three bank exports and two statement
    /// files (synthetic placeholders) in the inbox, no store yet.
    struct Env {
        settings: Settings,
        cache: BankCache,
        run: ServerRun,
        tmp: tempfile::TempDir,
    }

    impl Env {
        fn new() -> Env {
            let tmp = tempfile::tempdir().unwrap();
            let data = tmp.path().join("data");
            let inbox = data.join("eingang");
            std::fs::create_dir_all(&inbox).unwrap();
            // Used before the folder names were a setting.
            std::fs::create_dir_all(data.join("_europenny/index")).unwrap();
            for f in [
                "musterbank-nord-giro-2026-10.csv",
                "harbour-current-2026-10.csv",
                "musterbank-sued-2026-10.tsv",
            ] {
                std::fs::copy(fixtures().join("bank").join(f), inbox.join(f)).unwrap();
            }
            // The statements as filed, and one still in the inbox.
            let filed = data.join("finanzen/akten");
            std::fs::create_dir_all(&filed).unwrap();
            for f in [
                "musterbank-nord-auszug-2026-10.pdf",
                "musterbank-nord-auszug-2026-11.pdf",
                "musterbank-nord-umsaetze-2026-12.png",
            ] {
                std::fs::write(filed.join(f), format!("synthetic placeholder {f}")).unwrap();
            }
            std::fs::write(
                inbox.join("musterbank-nord-auszug-2026-11.pdf"),
                "synthetic placeholder in the inbox",
            )
            .unwrap();
            Env {
                settings: Settings::new(data),
                cache: BankCache::new(),
                run: ServerRun::new(),
                tmp,
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx {
                settings: &self.settings,
                today: d("2026-12-18"),
                now: "2026-12-18T08:00:00Z".to_string(),
                cache: &self.cache,
                run: &self.run,
            }
        }

        fn call(&self, name: &str, args: Value) -> ToolOutput {
            let map: Map<String, Value> = match args {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            let out = crate::tools::run_tool(&self.ctx(), name, Some(&map));
            // No account number is ever shown in full.
            for full in ["0099887766", "0099 8877 66", "44556677", "0011223344"] {
                assert!(!out.text.contains(full), "{name}: {}", out.text);
            }
            out
        }

        fn ok(&self, name: &str, args: Value) -> String {
            let out = self.call(name, args);
            assert!(!out.is_error, "{name}: {}", out.text);
            out.text
        }

        fn err(&self, name: &str, args: Value) -> String {
            let out = self.call(name, args);
            assert!(out.is_error, "{name}: {}", out.text);
            out.text
        }

        fn ops(&self) -> Vec<String> {
            europenny_intake::read_journal(&self.settings.data_dir)
                .map(|j| j.entries.into_iter().map(|e| e.op).collect())
                .unwrap_or_default()
        }
    }

    fn profile_toml(name: &str) -> String {
        std::fs::read_to_string(
            fixtures()
                .join("bank/profiles")
                .join(format!("{name}.toml")),
        )
        .unwrap()
    }

    fn statement(name: &str) -> String {
        std::fs::read_to_string(fixtures().join("statements").join(name)).unwrap()
    }

    /// A folder in the inbox that is called like the inbox: each name is
    /// its own file.
    #[test]
    fn a_listed_name_is_that_file() {
        let e = Env::new();
        let inbox = e.settings.data_dir.join("eingang");
        std::fs::create_dir(inbox.join("eingang")).unwrap();
        for f in ["a.csv", "eingang/a.csv", "eingang/b.csv"] {
            std::fs::write(inbox.join(f), f).unwrap();
        }
        for (given, want) in [
            ("eingang/a.csv", "eingang/a.csv"),
            ("a.csv", "eingang/a.csv"),
            ("eingang/eingang/a.csv", "eingang/eingang/a.csv"),
        ] {
            assert_eq!(resolve_file(&e.ctx(), given).unwrap().1, want, "{given}");
        }
        // The own folder of another europenny, below the data folder.
        let raw = e.settings.data_dir.join("old/_Europenny/sessions/raw");
        std::fs::create_dir_all(&raw).unwrap();
        std::fs::write(raw.join("s.csv"), "x").unwrap();
        let why = resolve_file(&e.ctx(), "old/_Europenny/sessions/raw/s.csv").unwrap_err();
        assert!(why.contains("own folder of a europenny"), "{why}");
    }

    #[test]
    fn way_one_probe_check_write_import() {
        let env = Env::new();
        let probe = env.ok(
            "statement_probe",
            json!({"file": "musterbank-nord-giro-2026-10.csv"}),
        );
        assert!(probe.contains("encoding windows-1252"), "{probe}");
        assert!(
            probe.contains("profile: encoding = \"windows-1252\""),
            "{probe}"
        );
        assert!(
            probe.contains("likely: delimiter = ';', header on line 4 (skip_lines = 3)"),
            "{probe}"
        );
        assert!(probe.contains("Auftraggeber/Empfänger"), "{probe}");
        let json = env.ok(
            "statement_probe",
            json!({"file": "eingang/harbour-current-2026-10.csv", "format": "json"}),
        );
        let v: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["probe"]["bom"], true);
        assert_eq!(v["file"], "eingang/harbour-current-2026-10.csv");

        // No profile is installed yet; another bank's does not fit; the
        // drafted one does.
        let e = env.err(
            "profile_check",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"}),
        );
        assert!(
            e.contains("is installed (installed: none)") && e.contains("profile-install"),
            "{e}"
        );
        let other = env.ok(
            "profile_check",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile_toml": profile_toml("harbour")}),
        );
        assert!(other.contains("verdict: fix the profile"), "{other}");
        let toml = profile_toml("musterbank-nord");
        let check = env.ok(
            "profile_check",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile_toml": toml}),
        );
        assert!(check.contains("5 rows read, 0 refused"), "{check}");
        assert!(
            check.contains("debits: 4, sum -1263.35 EUR; credits: 1, sum 3150.00 EUR"),
            "{check}"
        );
        assert!(
            check.starts_with("dry run: nothing was written\n"),
            "{check}"
        );
        assert!(check.contains("account ending 7766: read 5,"), "{check}");
        assert!(
            check.contains("account ending 7766: nothing stored yet for this account"),
            "{check}"
        );
        assert!(
            check.contains("verdict: the profile reads the whole file"),
            "{check}"
        );
        assert!(!env.settings.db_path.exists(), "a check creates no store");
        let half = toml.replace("\"Kartenzahlung\" = \"card\"\n", "");
        let check = env.ok(
            "profile_check",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile_toml": half}),
        );
        assert!(
            check.contains("kind labels not mapped (stored as other; add them to the profile's [kinds]): \"Kartenzahlung\" 1"),
            "{check}"
        );

        // Names: a pure rule, the TOML's name.
        for (name, why) in [
            ("../musterbank-nord", "lowercase"),
            ("Musterbank Nord", "lowercase"),
            ("giro", "equal"),
        ] {
            let e = env.err(
                "profile_write",
                json!({"name": name, "profile_toml": toml, "file": "musterbank-nord-giro-2026-10.csv"}),
            );
            assert!(e.contains(why), "{name}: {e}");
        }
        // A profile that refuses a row is not stored.
        let e = env.err(
            "profile_write",
            json!({"name": "harbour", "profile_toml": profile_toml("harbour"), "file": "musterbank-nord-giro-2026-10.csv"}),
        );
        assert!(e.starts_with("the profile was not stored"), "{e}");
        let w = env.ok(
            "profile_write",
            json!({"name": "musterbank-nord", "profile_toml": toml, "file": "musterbank-nord-giro-2026-10.csv"}),
        );
        assert!(
            w.starts_with(
                "profile musterbank-nord created at _europenny/profiles/musterbank-nord.toml"
            ),
            "{w}"
        );
        let stored = env
            .settings
            .data_dir
            .join("_europenny/profiles/musterbank-nord.toml");
        assert_eq!(std::fs::read_to_string(&stored).unwrap(), toml);
        let again = env.ok(
            "profile_write",
            json!({"name": "musterbank-nord", "profile_toml": toml, "file": "musterbank-nord-giro-2026-10.csv"}),
        );
        assert!(again.contains("unchanged"), "{again}");
        let changed = toml.replace("currency = \"EUR\"", "currency = \"EUR\"\n# second version");
        let e = env.err(
            "profile_write",
            json!({"name": "musterbank-nord", "profile_toml": changed, "file": "musterbank-nord-giro-2026-10.csv"}),
        );
        assert!(e.contains("replace"), "{e}");
        assert_eq!(std::fs::read_to_string(&stored).unwrap(), toml);
        let w = env.ok(
            "profile_write",
            json!({"name": "musterbank-nord", "profile_toml": changed, "file": "musterbank-nord-giro-2026-10.csv", "replace": true}),
        );
        assert!(w.contains("replaced"), "{w}");

        // Import by name, twice.
        let guide = env.ok("statement_guide", json!({}));
        assert!(
            guide.contains("Installed profiles: musterbank-nord\n"),
            "{guide}"
        );
        let imp = env.ok(
            "bank_import",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"}),
        );
        assert!(
            imp.contains("read 5, refused 0, pending not stored 0, already stored 0, stored under another form 0, stored from a statement 0, new 5,"),
            "{imp}"
        );
        let imp = env.ok(
            "bank_import",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"}),
        );
        assert!(
            imp.contains("read 5, refused 0, pending not stored 0, already stored 5, stored under another form 0, stored from a statement 0, new 0,"),
            "{imp}"
        );
        let e = env.err(
            "bank_import",
            json!({"file": "harbour-current-2026-10.csv", "profile": "musterbank-nord"}),
        );
        assert!(e.starts_with("nothing was imported"), "{e}");
        let e = env.err(
            "bank_import",
            json!({"file": "harbour-current-2026-10.csv", "profile": "harbor"}),
        );
        assert!(
            e.contains("no profile \"harbor\" is installed (installed: musterbank-nord)"),
            "{e}"
        );
        let check = env.ok(
            "profile_check",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"}),
        );
        assert!(
            check.contains("already stored 5, stored under another form 0, stored from a statement 0, new 0, held 0,"),
            "{check}"
        );
        let coverage = Store::open(&env.settings.db_path)
            .unwrap()
            .coverage("DE00210000000099887766")
            .unwrap();
        assert_eq!(coverage.len(), 1);
        assert_eq!(
            env.ops(),
            [
                "profile_write",
                "profile_write",
                "bank_import",
                "bank_import"
            ]
        );
    }

    #[test]
    fn way_two_check_and_write_booking_lists() {
        let env = Env::new();
        env.ok(
            "profile_write",
            json!({"name": "musterbank-nord", "profile_toml": profile_toml("musterbank-nord"), "file": "musterbank-nord-giro-2026-10.csv"}),
        );
        env.ok(
            "bank_import",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"}),
        );
        let oct = env.ok(
            "bookings_check",
            json!({"draft": statement("musterbank-nord-2026-10.toml")}),
        );
        assert!(oct.starts_with("dry run: nothing was written\n"), "{oct}");
        assert!(
            oct.contains(
                "\nstatement Girokonto Musterbank Nord (ending 7766) 2026-10-01 to 2026-10-31: 5 bookings"
            ),
            "{oct}"
        );
        assert!(
            oct.contains("balance: the bookings add up to the printed balances"),
            "{oct}"
        );
        assert!(
            oct.contains("balances by booking_date; printed at: page 1 top"),
            "{oct}"
        );
        assert!(oct.contains("already stored: 5; new: 0"), "{oct}");
        assert!(oct.contains("verdict: can be stored"), "{oct}");
        let missing = env.ok(
            "bookings_check",
            json!({"draft": statement("musterbank-nord-2026-11-missing.toml")}),
        );
        assert!(
            missing.contains("DOES NOT ADD UP, difference -1230 minor units (-12.30)"),
            "{missing}"
        );
        assert!(missing.contains("verdict: not storable"), "{missing}");
        let e = env.err(
            "bookings_write",
            json!({"draft": statement("musterbank-nord-2026-11-missing.toml")}),
        );
        assert!(e.contains("difference -1230 minor units"), "{e}");
        let bad =
            statement("musterbank-nord-2026-11.toml").replace("amount = -1230", "amount = -12.30");
        let e = env.err("bookings_check", json!({"draft": bad}));
        assert!(e.contains("-4990"), "{e}");
        let nowhere = statement("musterbank-nord-2026-11.toml")
            .replace("musterbank-nord-auszug-2026-11.pdf", "fehlt.pdf");
        let c = env.ok("bookings_check", json!({"draft": nowhere}));
        assert!(
            c.contains("outcome: would be refused:\n  source: no file"),
            "{c}"
        );
        assert!(
            env.err("bookings_write", json!({"draft": nowhere}))
                .starts_with("nothing was stored")
        );
        // A statement still in the inbox: refused by the check (would be)
        // and by the write, with the same text.
        let unfiled =
            statement("musterbank-nord-2026-11.toml").replace("finanzen/akten/", "eingang/");
        let c = env.ok("bookings_check", json!({"draft": unfiled}));
        assert!(c.contains("outcome: would be refused:\n  source: eingang/musterbank-nord-auszug-2026-11.pdf is still in the inbox; file it first"), "{c}");
        let e = env.err("bookings_write", json!({"draft": unfiled}));
        assert!(e.contains("is still in the inbox"), "{e}");
        // Nothing under _europenny/ is read.
        let own = statement("musterbank-nord-2026-11.toml").replace(
            "finanzen/akten/musterbank-nord-auszug-2026-11.pdf",
            "_Europenny/europenny.db",
        );
        let c = env.ok("bookings_check", json!({"draft": own}));
        assert!(c.contains("tools do not read them"), "{c}");
        let e = env.err(
            "statement_probe",
            json!({"file": "_europenny/europenny.db"}),
        );
        assert!(e.contains("tools do not read them"), "{e}");

        let w = env.ok(
            "bookings_write",
            json!({"draft": statement("musterbank-nord-2026-10.toml")}),
        );
        assert!(
            w.contains("0 new, 5 already stored, balance-checked"),
            "{w}"
        );
        let w = env.ok(
            "bookings_write",
            json!({"draft": statement("musterbank-nord-2026-11.toml")}),
        );
        assert!(w.starts_with("import: written to the store\n"), "{w}");
        assert!(
            w.contains(
                "\nstored statement Girokonto Musterbank Nord (ending 7766) 2026-11-01 to 2026-11-30: 5 new"
            ),
            "{w}"
        );
        let w = env.ok(
            "bookings_write",
            json!({"draft": statement("musterbank-nord-2026-12-no-balances.toml"), "format": "json"}),
        );
        let v: Value = serde_json::from_str(&w).unwrap();
        assert_eq!(v["balance_checked"], false);
        // The findings say what the statement without balances cannot prove.
        let f = env.ok("findings", json!({"as_of": "2026-12-18"}));
        assert!(f.contains("Not proven or exported"), "{f}");
        let ops = env.ops();
        assert_eq!(
            ops.iter().filter(|o| *o == "bookings_write").count(),
            3,
            "{ops:?}"
        );
    }

    /// A dollar statement of the euro account: every tool that shows its
    /// days says that they do not tell the currencies apart.
    #[test]
    fn an_account_with_two_currencies_says_so_beside_its_days() {
        let env = Env::new();
        env.ok(
            "profile_write",
            json!({"name": "musterbank-nord", "profile_toml": profile_toml("musterbank-nord"), "file": "musterbank-nord-giro-2026-10.csv"}),
        );
        env.ok(
            "bank_import",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"}),
        );
        env.ok(
            "bookings_write",
            json!({"draft": statement("musterbank-nord-2026-10.toml")}),
        );
        let apart = "holds EUR and USD, and its covered days do not tell them apart";
        let status = env.ok("bank_status", json!({}));
        assert!(status.contains("(ending 7766) 2026-10-01 to 2026-10-31: balance-checked"));
        assert!(!status.contains(" apart"), "{status}");
        let search = env.ok("search", json!({"query": "rent"}));
        assert!(search.contains("bank data ends 2026-10-31"), "{search}");

        let dollars = statement("musterbank-nord-2026-11.toml")
            .replace("from = \"2026", "currency = \"USD\"\nfrom = \"2026");
        let w = env.ok("bookings_write", json!({"draft": dollars}));
        assert!(w.contains(&format!("account ending 7766 {apart}")), "{w}");
        let status = env.ok("bank_status", json!({}));
        assert!(
            status.contains("  2026-10-01 to 2026-11-30: proven ("),
            "{status}"
        );
        assert!(status.contains(apart), "{status}");
        for (month, last, currency) in [("10", "31", "EUR"), ("11", "30", "USD")] {
            let line = format!(
                "(ending 7766) in {currency} 2026-{month}-01 to 2026-{month}-{last}: balance-checked"
            );
            assert!(status.contains(&line), "{line}: {status}");
        }
        let json = env.ok("bank_status", json!({"format": "json"}));
        let v: Value = serde_json::from_str(&json).unwrap();
        let note = v["accounts"][0]["currency_note"].as_str().unwrap();
        assert!(note.ends_with(apart), "{note}");
        // The end of the data is the last day any of it reaches, here and in
        // the brief at the start of a session.
        let search = env.ok("search", json!({"query": "rent"}));
        assert!(search.contains("bank data ends 2026-11-30"), "{search}");
        assert!(!search.contains("several currencies"), "{search}");
        let brief = crate::brief::start_brief(&env.ctx(), false).unwrap();
        assert!(brief.contains("bank data ends 2026-11-30"), "{brief}");
    }

    /// Two statements whose balances do not close over the months between
    /// them, and a second currency: the digest and the findings say so.
    #[test]
    fn a_gap_on_an_account_with_two_currencies_reaches_the_digest() {
        let env = Env::new();
        let august = statement("musterbank-nord-2026-10.toml").replace("\"2026-10-", "\"2026-08-");
        let november = statement("musterbank-nord-2026-11.toml")
            .replace("opening_balance = 250000", "opening_balance = 240000")
            .replace("closing_balance = 438180", "closing_balance = 428180");
        let dollars = august.replace("from = \"2026", "currency = \"USD\"\nfrom = \"2026");
        for draft in [august, november, dollars] {
            env.ok("bookings_write", json!({"draft": draft}));
        }
        for tool in ["digest", "findings"] {
            let text = env.ok(tool, json!({}));
            assert!(
                text.contains("2026-09-01 to 2026-10-31 (gap)"),
                "{tool}: {text}"
            );
        }
    }

    #[test]
    fn only_the_person_retires_restores_or_accepts_and_status_shows_it() {
        let mut env = Env::new();
        env.ok(
            "profile_write",
            json!({"name": "musterbank-nord", "profile_toml": profile_toml("musterbank-nord"), "file": "musterbank-nord-giro-2026-10.csv"}),
        );
        env.ok(
            "bank_import",
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"}),
        );
        for name in [
            "musterbank-nord-2026-10.toml",
            "musterbank-nord-2026-12-no-balances.toml",
        ] {
            env.ok("bookings_write", json!({"draft": statement(name)}));
        }
        let ids = |month: &str| -> Vec<String> {
            Store::open_read_only(&env.settings.db_path)
                .unwrap()
                .unwrap()
                .transactions(None, None)
                .unwrap()
                .into_iter()
                .filter(|t| t.booking_date.to_string().starts_with(month))
                .map(|t| t.id)
                .collect()
        };
        let proven = ids("2026-10")[0].clone();
        let loose = ids("2026-12")[0].clone();
        let status = env.ok("bank_status", json!({}));
        assert!(
            status.contains("account Girokonto Musterbank Nord (ending 7766)"),
            "{status}"
        );
        assert!(
            status.contains("2026-10-01 to 2026-10-31: proven ("),
            "{status}"
        );
        assert!(
            status.contains("2026-11-01 to 2026-11-30: gap\n"),
            "{status}"
        );
        assert!(
            status.contains("2026-12-01 to 2026-12-15: unproven ("),
            "{status}"
        );
        let one = env.ok("bank_status", json!({"booking": proven}));
        assert!(
            one.contains("proven by the balance-checked statement"),
            "{one}"
        );
        assert!(
            one.contains("source csv") && one.contains("source statement"),
            "{one}"
        );
        assert!(
            env.err("bank_status", json!({"booking": "nope"}))
                .contains("no booking")
        );

        // A booking the October statement proves cannot be retired.
        let e = env.err("booking_retire", json!({"id": proven, "reason": "falsch"}));
        assert!(e.contains("cannot be retired"), "{e}");
        assert!(
            env.err("booking_retire", json!({"id": loose, "reason": " "}))
                .contains("reason is empty")
        );
        let r = env.ok(
            "booking_retire",
            json!({"id": loose, "reason": "die Bank hat es storniert, sagt die Person"}),
        );
        // Shown as ten hex digits and the ordinal.
        let shown = format!("{}-{}", &loose[..10], loose.rsplit('-').next().unwrap());
        assert!(r.starts_with(&format!("retired {shown} ")), "{r}");
        assert!(!r.contains(loose.as_str()), "{r}");
        let f = env.ok("findings", json!({"as_of": "2026-12-18"}));
        assert!(f.contains("1 booking(s) retired by the person"), "{f}");
        assert!(
            env.ok("bank_status", json!({}))
                .contains(&format!("retired {shown}"))
        );
        // A unique prefix is accepted.
        let r = env.ok("booking_restore", json!({"id": &loose[..12]}));
        assert!(r.contains("it counts again"), "{r}");
        let e = env.err("held_accept", json!({"id": 99}));
        assert!(e.contains("nothing was changed: 99 is no held row"), "{e}");
        let ops = env.ops();
        for op in ["bank_retire", "bank_restore"] {
            assert_eq!(ops.iter().filter(|o| *o == op).count(), 1, "{ops:?}");
        }

        let s = render_accepted(
            &HeldAccepted {
                transaction_id: "abc-0".into(),
                proof_broken: Vec::new(),
            },
            &["w".to_string()],
        );
        // The id is marked as an id; shown as it is when the store does not
        // hold it.
        assert_eq!(
            s,
            format!("stored the held row as {}\nwarning: w\n", mark("abc-0"))
        );
        assert_eq!(
            europenny_bank::ids::show(&s, &Default::default()),
            "stored the held row as abc-0\nwarning: w\n"
        );
        // Read-only and unattended servers show the status but change nothing.
        for profile in [ToolProfile::ReadOnly, ToolProfile::Unattended] {
            env.settings.profile = profile;
            env.ok("bank_status", json!({}));
            for (name, args) in [
                ("booking_retire", json!({"id": loose, "reason": "x"})),
                ("booking_restore", json!({"id": loose})),
                ("held_accept", json!({"id": 1})),
            ] {
                assert!(env.err(name, args).contains("not available"), "{name}");
            }
        }
    }

    #[test]
    fn profiles_and_paths_limit_the_writing_tools() {
        let mut env = Env::new();
        let write = json!({"name": "musterbank-nord", "profile_toml": profile_toml("musterbank-nord"), "file": "musterbank-nord-giro-2026-10.csv"});
        let import =
            json!({"file": "musterbank-nord-giro-2026-10.csv", "profile": "musterbank-nord"});
        let draft = json!({"draft": statement("musterbank-nord-2026-11.toml")});
        env.settings.profile = ToolProfile::ReadOnly;
        for (name, args) in [
            ("profile_write", &write),
            ("bank_import", &import),
            ("bookings_write", &draft),
        ] {
            assert!(
                env.err(name, args.clone()).contains("not available"),
                "{name}"
            );
        }
        env.ok("bookings_check", draft.clone());
        env.ok(
            "statement_probe",
            json!({"file": "musterbank-sued-2026-10.tsv"}),
        );
        env.settings.profile = ToolProfile::Unattended;
        assert!(
            env.err("profile_write", write.clone())
                .contains("not available")
        );
        assert!(
            env.err("bookings_write", draft.clone())
                .contains("not available")
        );
        // Unattended imports with an installed profile only: none is
        // installed, so nothing is imported.
        assert!(
            env.err("bank_import", import.clone())
                .contains("is installed (installed: none)")
        );
        assert!(!env.settings.db_path.exists());
        assert!(env.ops().is_empty());
        // The installed profile does not read the file: nothing imported.
        let sued = profile_toml("musterbank-sued")
            .replace("name = \"musterbank-sued\"", "name = \"musterbank-nord\"");
        europenny_bank::write_profile(&env.settings.data_dir, "musterbank-nord", &sued, false)
            .unwrap();
        let e = env.err("bank_import", import.clone());
        assert!(e.starts_with("nothing was imported"), "{e}");
        assert!(!env.settings.db_path.exists());
        assert!(env.ops().is_empty());

        // A store outside <data>/_europenny/ is never written by a tool.
        env.settings.profile = ToolProfile::Full;
        env.settings.db_path = env.tmp.path().join("europenny.db");
        assert!(
            env.err("bookings_write", draft.clone())
                .contains("tools write only there")
        );
        assert!(
            env.err("bank_import", import)
                .contains("tools write only there")
        );
        assert!(!env.settings.db_path.exists());
        // Files outside the data folder are refused before anything is read.
        std::fs::write(env.tmp.path().join("outside.csv"), "a;b\n").unwrap();
        for file in [
            "../outside.csv",
            "Z:/europenny-test-no-such-folder-0f3a/outside.csv",
            "/europenny-test-no-such-folder-0f3a/outside.csv",
            "eingang/../../outside.csv",
        ] {
            env.err("statement_probe", json!({"file": file}));
        }
        let long = "x".repeat(MAX_PROFILE_CHARS + 1);
        let e = env.err(
            "profile_check",
            json!({"file": "a.csv", "profile_toml": long}),
        );
        assert!(e.contains("too long"), "{e}");
        let e = env.err(
            "profile_check",
            json!({"file": "musterbank-sued-2026-10.tsv"}),
        );
        assert!(e.contains("give either profile"), "{e}");
    }

    /// A balance column is checked row by row, in the check and the import;
    /// a break is reported, not refused.
    #[test]
    fn the_running_balance_is_reported() {
        let env = Env::new();
        let toml = profile_toml("musterbank-sued");
        let c = env.ok(
            "profile_check",
            json!({"file": "musterbank-sued-2026-10.tsv", "profile_toml": toml}),
        );
        assert!(
            c.contains("running balance consistent on all 4 rows"),
            "{c}"
        );
        let inbox = env.settings.data_dir.join("eingang");
        let broken = std::fs::read_to_string(inbox.join("musterbank-sued-2026-10.tsv"))
            .unwrap()
            .replace("2'980.10", "2'980.00");
        std::fs::write(inbox.join("musterbank-sued-broken.tsv"), broken).unwrap();
        let c = env.ok(
            "profile_check",
            json!({"file": "musterbank-sued-broken.tsv", "profile_toml": toml}),
        );
        assert!(
            c.contains("running balance breaks at line 4 (2026-10-05): difference -10 minor units (2 break(s) in 3 rows checked)\n  line 4 (2026-10-05): expected 2980.10, printed 2980.00, difference -0.10\n"),
            "{c}"
        );
        assert!(
            c.contains("verdict: the profile reads the whole file"),
            "{c}"
        );
        env.ok(
            "profile_write",
            json!({"name": "musterbank-sued", "profile_toml": toml, "file": "musterbank-sued-2026-10.tsv"}),
        );
        let imp = env.ok(
            "bank_import",
            json!({"file": "musterbank-sued-2026-10.tsv", "profile": "musterbank-sued"}),
        );
        assert!(
            imp.contains("running balance consistent on all 4 rows"),
            "{imp}"
        );
        // Handed over in a chat, it waits no longer.
        let done = |f: &str| {
            let at = inbox.join(f).to_string_lossy().replace('\\', "/");
            europenny_sessions::done_since(&env.settings.data_dir, &at)
        };
        assert!(done("musterbank-sued-2026-10.tsv").is_some());
        assert_eq!(done("musterbank-sued-broken.tsv"), None);
    }

    /// Path strings only, no file system access.
    #[test]
    fn the_store_must_lie_in_the_europenny_folder() {
        let data = Path::new("daten");
        assert!(store_path_problem(data, Path::new("daten/_europenny/europenny.db")).is_none());
        assert!(store_path_problem(data, Path::new("daten/./_europenny/x.db")).is_none());
        for bad in [
            "daten/europenny.db",
            "daten/_europenny/sub/europenny.db",
            "andere/_europenny/europenny.db",
            "daten/_europenny/../europenny.db",
            "daten/_europenny",
            "europenny.db",
        ] {
            assert!(store_path_problem(data, Path::new(bad)).is_some(), "{bad}");
        }
        let segs = |s: &str| -> Vec<String> { s.split('/').map(str::to_string).collect() };
        for own in [
            "_europenny/europenny.db",
            "_EUROPENNY/profiles/x.toml",
            "_europenny",
        ] {
            assert!(reserved_path_problem(&segs(own)).is_some(), "{own}");
        }
        for fine in [
            "eingang/_europenny.csv",
            "finanzen/_europenny/x.pdf",
            "a.csv",
        ] {
            assert!(reserved_path_problem(&segs(fine)).is_none(), "{fine}");
        }
        assert!(in_inbox("eingang/a.pdf", "eingang"));
        assert!(in_inbox("Eingang/sub/a.pdf", "eingang"));
        assert!(in_inbox("post/eingang/a.pdf", "post/eingang"));
        assert!(in_inbox("post\\eingang\\a.pdf", "post/eingang"));
        for (rel, inbox) in [
            ("finanzen/akten/a.pdf", "eingang"),
            ("eingang", "eingang"),
            ("eingang-alt/a.pdf", "eingang"),
            ("a.pdf", ""),
        ] {
            assert!(!in_inbox(rel, inbox), "{rel} in {inbox}");
        }
        let m = migrate_entry(2, None);
        assert_eq!(m.op, "bank_migrate");
        assert_eq!(m.detail.as_deref(), Some("bank store schema 2 to 4"));
        let m = migrate_entry(2, Some(Path::new("x/europenny.db.v2.bak")));
        assert_eq!(
            m.detail.as_deref(),
            Some(
                "bank store schema 2 to 4; the file before the upgrade is kept as europenny.db.v2.bak"
            )
        );
        assert!(migration_of(&Store::open_in_memory().unwrap()).is_none());
        assert!(GUIDE.chars().count() < 3_000, "{}", GUIDE.chars().count());
        // Only the CSV way is offered; the held-back tools are not named.
        for named in [
            "statement_probe",
            "profile_check",
            "profile_write",
            "bank_import",
            "[kinds]",
            "bank_id",
            "not yet supported",
            "CSV export of the same period from the bank's site",
        ] {
            assert!(GUIDE.contains(named), "{named}");
        }
        for held in crate::tools::HELD_BACK {
            assert!(!GUIDE.contains(held), "{held}");
        }
        assert!(!GUIDE.contains('\u{2013}') && !GUIDE.contains('\u{2014}'));
    }

    /// Follow-up round, items 4 and 5: the status shows legacy stretches
    /// beside the coverage, in date order, and counts possible twins.
    #[test]
    fn status_shows_legacy_stretches_and_twins() {
        let day = |s: &str| Date::parse_iso(s).unwrap();
        let st = BankStatus {
            accounts: vec![europenny_bank::AccountStatus {
                account: "DE00100000001234567890".to_string(),
                account_shown: "Girokonto ending 7890".to_string(),
                bookings: 5,
                data_ends: Some(day("2026-11-09")),
                coverage: vec![europenny_bank::CoverageInterval {
                    from: day("2026-11-03"),
                    to: day("2026-11-08"),
                    firmness: europenny_bank::Firmness::Export,
                    sources: vec!["nov.csv".to_string()],
                    running_balance_consistent: false,
                }],
                legacy: false,
                legacy_stretches: vec![europenny_bank::LegacyStretch {
                    from: day("2026-10-01"),
                    to: day("2026-10-20"),
                    bookings: 3,
                }],
                stretches: vec![
                    europenny_bank::Stretch {
                        from: day("2026-10-01"),
                        to: day("2026-10-20"),
                        basis: europenny_bank::Basis::Legacy,
                    },
                    europenny_bank::Stretch {
                        from: day("2026-10-21"),
                        to: day("2026-11-02"),
                        basis: europenny_bank::Basis::Gap,
                    },
                    europenny_bank::Stretch {
                        from: day("2026-11-03"),
                        to: day("2026-11-08"),
                        basis: europenny_bank::Basis::Exported,
                    },
                ],
                broken: Vec::new(),
                anchors: 0,
                closed_from: None,
                currency_note: None,
            }],
            held: Vec::new(),
            retired: Vec::new(),
            statements: Vec::new(),
            upgrade_note: None,
            twins: vec![europenny_bank::Twin {
                phantom: "aa-0".to_string(),
                phantom_shown: "aa-0 (2026-11-05, -12.34, Shop Beispiel)".to_string(),
                confirmed: "bb-0".to_string(),
                confirmed_shown: "bb-0 (2026-11-08, -12.34, Shop Beispiel)".to_string(),
                import_id: 2,
            }],
        };
        let text = render_status(&st);
        assert!(
            text.contains("  2026-10-01 to 2026-10-20: legacy (3 bookings imported before coverage was recorded)\n  2026-10-21 to 2026-11-02: gap\n  2026-11-03 to 2026-11-08: exported (nov.csv)\n"),
            "{text}"
        );
        assert!(text.contains("possible twins: 1\n  aa-0 (2026-11-05, -12.34, Shop Beispiel) may be an earlier pending form of bb-0"), "{text}");
    }
}
