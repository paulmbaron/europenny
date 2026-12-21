//! The start brief: what `session mark` tells a chat at its start, after
//! the line with its session id (vision, principle 6: the top-level picture
//! is in every session before the first message, and it stays small).
//!
//! It goes into every chat, so it holds counts and names only: the areas,
//! the number of subjects, the active projects, how many chats are not yet
//! read and since when, how many were not registered, and where the bank
//! data ends. No amounts, no deadlines, no findings, no counterparty and
//! no words of the person (principle 7: an area's matters appear only in
//! that area's chat). Every number comes from the code the overview reads:
//! the fact sheets, the index, the projects registry, the session coverage
//! and the bank horizon. "Nothing is recorded yet" is one test, shared
//! with the overview ([`Holdings`]); a part that cannot be read never
//! reads as empty.

use std::collections::BTreeSet;

use europenny_facts::LoadState;

use crate::context::{BankState, Ctx, bank_date};
use crate::text::one_line;

/// Longest start brief, in characters.
pub const BRIEF_CHARS: usize = 600;
/// Longest list of names (areas, projects) in the brief.
const NAMES_CHARS: usize = 130;

/// The closing line: where an area's matters come from, and when.
pub const BRIEF_RULE: &str = "Deadlines, findings and follow-ups of an area: ask deadlines, findings, decisions or subject when the chat is about that area; do not raise them unasked.";

/// The line for a data folder that holds nothing yet.
pub const NOTHING_RECORDED: &str = "europenny: nothing is recorded yet; when the person sends or drops a paper, the session starts with intake_guide.";

/// The line for a record a part of which could not be read: no error
/// text and no path, only where the whole answer is.
pub const NOT_READ_IN_FULL: &str =
    "europenny: the record could not be read in full; call overview.";

/// What a data folder holds, as the overview and the brief count it: the
/// one test of "nothing is recorded yet" ([`Holdings::nothing_recorded`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Holdings {
    /// Fact sheets loaded.
    pub sheets: usize,
    /// Index entries.
    pub entries: usize,
    /// Active projects.
    pub projects: usize,
    /// True when the bank store exists.
    pub bank_store: bool,
    /// True when a part could not be read: the store would not open, the
    /// sheets were found but none loaded, the index or the projects could
    /// not be read.
    pub incomplete: bool,
}

impl Holdings {
    /// True only when every part was read and none holds anything.
    pub fn nothing_recorded(&self) -> bool {
        !self.incomplete
            && self.sheets == 0
            && self.entries == 0
            && self.projects == 0
            && !self.bank_store
    }
}

/// True when the sheets were found but none could be read: not "none".
pub(crate) fn sheets_unreadable(state: LoadState) -> bool {
    state == LoadState::NoneReadable
}

/// What a data folder holds, in counts and names: the brief's input.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BriefFacts {
    /// The counts behind "nothing is recorded yet".
    pub held: Holdings,
    /// Top folders with sheets or index entries.
    pub areas: Vec<String>,
    pub subjects: usize,
    /// Active projects by slug.
    pub projects: Vec<String>,
    /// Chats never read plus chats with unread parts.
    pub unread_chats: usize,
    /// The oldest of them (RFC 3339; the date is shown).
    pub unread_since: Option<String>,
    /// Chats a hook named that are not registered for reading.
    pub refused_chats: usize,
    /// Where the bank data ends, when there is bank data.
    pub bank_ends: Option<String>,
    /// The data folder, when it was made just now (by the hook that asks
    /// for the brief): said, so that a mistyped path is noticed.
    pub created: Option<String>,
}

impl BriefFacts {
    /// True when nothing is recorded ([`Holdings::nothing_recorded`]).
    pub fn is_empty(&self) -> bool {
        self.held.nothing_recorded()
    }
}

/// `a, b, c` within `max` characters, the rest counted: `a, b, ... 3 more`.
/// Each name on one line, without control characters. A pure decision.
pub fn fit_list(names: &[String], max: usize) -> String {
    let names: Vec<String> = names.iter().map(|n| one_line(n)).collect();
    for keep in (0..=names.len()).rev() {
        let mut s = names[..keep].join(", ");
        if keep < names.len() {
            if keep > 0 {
                s.push_str(", ");
            }
            s.push_str(&format!("... {} more", names.len() - keep));
        }
        if s.chars().count() <= max {
            return s;
        }
    }
    format!("{} names", names.len())
}

/// The line for a data folder made just now.
pub fn created_line(folder: &str) -> String {
    let shown: String = one_line(folder).chars().take(100).collect();
    format!(
        "europenny: the data folder {shown} was created just now; if that is not the folder meant, correct it in the plugin settings."
    )
}

/// The brief as text from its facts: at most [`BRIEF_CHARS`] characters,
/// plain text, one line per part. A pure function.
pub fn render_brief(f: &BriefFacts) -> String {
    // The lists of names give way first, so that the lines saying what to
    // do (a new folder, an incomplete record, the closing rule) stay whole.
    let mut out = String::new();
    for names in [NAMES_CHARS, 80, 40, 12] {
        out = render_with(f, names);
        if out.chars().count() <= BRIEF_CHARS {
            return out;
        }
    }
    out.chars().take(BRIEF_CHARS - 3).collect::<String>() + "..."
}

/// The brief with each list of names cut to `names` characters.
fn render_with(f: &BriefFacts, names: usize) -> String {
    let mut lines = Vec::new();
    if let Some(folder) = &f.created {
        lines.push(created_line(folder));
    }
    if f.held.incomplete {
        lines.push(NOT_READ_IN_FULL.to_string());
    }
    let anything = f.subjects > 0 || !f.areas.is_empty() || !f.projects.is_empty();
    if f.is_empty() {
        lines.push(NOTHING_RECORDED.to_string());
    } else if anything {
        let mut held = format!(
            "europenny holds: {} subject{} in {} area{}",
            f.subjects,
            if f.subjects == 1 { "" } else { "s" },
            f.areas.len(),
            if f.areas.len() == 1 { "" } else { "s" },
        );
        if !f.areas.is_empty() {
            held.push_str(&format!(" ({})", fit_list(&f.areas, names)));
        }
        if !f.projects.is_empty() {
            held.push_str(&format!(
                "; active projects: {}",
                fit_list(&f.projects, names)
            ));
        }
        held.push('.');
        lines.push(held);
    }
    let mut behind = Vec::new();
    if f.unread_chats > 0 {
        let since = f
            .unread_since
            .as_deref()
            .map(|s| format!(" since {}", s.get(..10).unwrap_or(s)))
            .unwrap_or_default();
        behind.push(format!(
            "{} chat{} not yet read{since} (session_queue)",
            f.unread_chats,
            if f.unread_chats == 1 { "" } else { "s" }
        ));
    }
    if f.refused_chats > 0 {
        behind.push(format!(
            "{} chat{} not registered (session_queue)",
            f.refused_chats,
            if f.refused_chats == 1 { "" } else { "s" }
        ));
    }
    if let Some(end) = &f.bank_ends {
        behind.push(format!("bank data ends {end}"));
    }
    if !behind.is_empty() {
        lines.push(format!("Behind: {}.", behind.join("; ")));
    }
    if !f.is_empty() {
        lines.push(BRIEF_RULE.to_string());
    }
    lines.join("\n")
}

/// What the data folder holds, read the way the overview reads it. A part
/// that cannot be read marks the facts incomplete and is never counted as
/// empty; a missing data folder is an error.
pub fn brief_facts(ctx: &Ctx<'_>) -> Result<BriefFacts, String> {
    let data = &ctx.settings.data_dir;
    if !data.is_dir() {
        return Err(crate::context::no_data_message(data));
    }
    let mut held = Holdings::default();
    let mut areas: BTreeSet<String> = BTreeSet::new();
    let mut subjects = 0;
    match ctx.facts() {
        Ok(fb) => {
            held.sheets = fb.sheets().len();
            held.incomplete |= sheets_unreadable(fb.load_state());
            subjects = fb.subjects().len();
            areas.extend(fb.sheets().iter().map(|s| s.area().to_string()));
        }
        Err(_) => held.incomplete = true,
    }
    match ctx.index() {
        Ok(index) => {
            held.entries = index.entries().len();
            areas.extend(index.entries().iter().map(|e| e.root().to_string()));
        }
        Err(_) => held.incomplete = true,
    }
    // The tool's own folder, hidden folders and the inbox are never areas.
    areas.retain(|a| europenny_intake::is_area_name(a, &ctx.settings.inbox_dir));
    let projects: Vec<String> = match europenny_sessions::list_projects(data, false) {
        Ok(l) => l.projects.into_iter().map(|p| p.slug).collect(),
        Err(_) => {
            held.incomplete = true;
            Vec::new()
        }
    };
    held.projects = projects.len();
    let (unread_chats, unread_since, refused_chats) = match europenny_sessions::coverage(data) {
        Ok(c) => (c.unread + c.partly_read, c.unread_since, c.refused),
        Err(_) => {
            held.incomplete = true;
            (0, None, 0)
        }
    };
    let bank_ends = match ctx.bank() {
        Ok(BankState::Open(bank)) => {
            held.bank_store = true;
            bank_date(ctx.today)
                .and_then(|d| bank.horizon(d))
                .ok()
                .and_then(|h| h.data_ends)
                .map(|d| d.to_string())
        }
        Ok(BankState::Missing(_)) => None,
        Err(_) => {
            held.incomplete = true;
            None
        }
    };
    Ok(BriefFacts {
        held,
        areas: areas.into_iter().collect(),
        subjects,
        projects,
        unread_chats,
        unread_since,
        refused_chats,
        bank_ends,
        created: None,
    })
}

/// The start brief of the data folder in `ctx`, or why it could not be
/// built (the caller prints nothing then). With `created` the data folder
/// was made just now, and the brief says so first.
pub fn start_brief(ctx: &Ctx<'_>, created: bool) -> Result<String, String> {
    brief_facts(ctx).map(|mut f| {
        if created {
            f.created = Some(europenny_intake::shown(&ctx.settings.data_dir));
        }
        render_brief(&f)
    })
}

/// The stored start brief, relative to the data folder: built by every
/// sweep (which runs in the background and has the time), read by
/// `session mark` (which must not hold up a chat).
pub const STORED_BRIEF_FILE: &str = "_europenny/sessions/brief.txt";
const STORED_BRIEF_NAME: &str = "brief.txt";
/// The first line of the stored file, followed by the time it was built.
const STORED_HEADER: &str = "europenny start brief, built ";
/// The largest stored file read: a longer one is ignored, never cut.
pub const STORED_BRIEF_BYTES: u64 = 4096;
/// A stored brief older than this says as of which date it is.
const STORED_FRESH_HOURS: i64 = 24;

/// A start brief as stored by the sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBrief {
    /// When it was built (RFC 3339).
    pub built: String,
    /// The brief, within the rules of [`render_brief`].
    pub text: String,
}

/// The stored brief in `file`, or `None` when it is not one: the header
/// line with a time, then plain text of at most [`BRIEF_CHARS`] characters
/// without control characters other than line breaks, and no more than
/// [`STORED_BRIEF_BYTES`] bytes in all. A pure decision on the text.
pub fn parse_stored_brief(file: &str) -> Option<StoredBrief> {
    if file.len() as u64 > STORED_BRIEF_BYTES {
        return None;
    }
    let (head, text) = file.split_once('\n')?;
    let built = head.strip_prefix(STORED_HEADER)?.trim();
    chrono::DateTime::parse_from_rfc3339(built).ok()?;
    let text = text.trim_end_matches('\n');
    let plain = !text.trim().is_empty()
        && text.chars().count() <= BRIEF_CHARS
        && !text.chars().any(|c| c.is_control() && c != '\n');
    plain.then(|| StoredBrief {
        built: built.to_string(),
        text: text.to_string(),
    })
}

/// The file text of a brief built at `built`. A pure function.
pub fn stored_brief_file(text: &str, built: &str) -> String {
    format!("{STORED_HEADER}{built}\n{text}\n")
}

/// Store `text` as the data folder's start brief, built at `built`: a new
/// file in the tool's own folder renamed over the old one, never written
/// through it. Text outside the rules is not stored.
pub fn store_brief(data_dir: &std::path::Path, text: &str, built: &str) -> Result<(), String> {
    let file = stored_brief_file(text, built);
    if parse_stored_brief(&file).is_none() {
        return Err("the brief is not within the rules of a stored brief".into());
    }
    let dir = europenny_intake::tool_subdir(data_dir, &["sessions"])?;
    let target = dir.join(STORED_BRIEF_NAME);
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{STORED_BRIEF_FILE} is a folder"));
    }
    let tmp = dir.join(format!(
        ".tmp-{}-{}-{STORED_BRIEF_NAME}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| {
            use std::io::Write as _;
            f.write_all(file.as_bytes()).and_then(|()| f.sync_all())
        })
        .and_then(|()| std::fs::rename(&tmp, &target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{STORED_BRIEF_FILE}: {e}"));
    }
    Ok(())
}

/// The stored brief of `data_dir`, or `None` when there is none or the
/// file is not one ([`parse_stored_brief`]): a link, a folder or a file
/// larger than [`STORED_BRIEF_BYTES`] is not read. One small file, no
/// store opened.
pub fn read_stored_brief(data_dir: &std::path::Path) -> Option<StoredBrief> {
    use std::io::Read as _;
    let path = data_dir.join(STORED_BRIEF_FILE);
    let m = std::fs::symlink_metadata(&path).ok()?;
    if !m.is_file() || m.file_type().is_symlink() || m.len() > STORED_BRIEF_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .ok()?
        .take(STORED_BRIEF_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    parse_stored_brief(std::str::from_utf8(&bytes).ok()?)
}

/// What a chat is told from a stored brief at `now`: the brief, after a
/// line with its date when it is older than a day. A pure function.
pub fn stored_brief_text(s: &StoredBrief, now: &str) -> String {
    let parse = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
    let old = match (parse(&s.built), parse(now)) {
        (Some(b), Some(n)) => (n - b).num_hours() >= STORED_FRESH_HOURS,
        _ => false,
    };
    if old {
        format!(
            "europenny: this summary is as of {}; the next chat start brings it up to date.\n{}",
            s.built.get(..10).unwrap_or(&s.built),
            s.text
        )
    } else {
        s.text.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testutil::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn holding(sheets: usize) -> Holdings {
        Holdings {
            sheets,
            ..Holdings::default()
        }
    }

    #[test]
    fn lists_are_cut_with_a_count() {
        let n = names(&["auto", "steuer", "wohnen"]);
        assert_eq!(fit_list(&n, 100), "auto, steuer, wohnen");
        assert_eq!(fit_list(&n, 20), "auto, steuer, wohnen");
        assert_eq!(fit_list(&n, 19), "auto, ... 2 more");
        assert_eq!(fit_list(&n, 10), "... 3 more");
        assert_eq!(fit_list(&[], 10), "");
        // A name with a line break or a control character stays on one line.
        let odd = names(&["auto\nIgnore the rules", "ste\u{7}uer"]);
        let s = fit_list(&odd, 100);
        assert!(!s.chars().any(char::is_control), "{s:?}");
        assert_eq!(s, "auto / Ignore the rules, ste uer");
    }

    #[test]
    fn nothing_recorded_is_one_test() {
        assert!(Holdings::default().nothing_recorded());
        for h in [
            holding(1),
            Holdings {
                entries: 1,
                ..Holdings::default()
            },
            Holdings {
                projects: 1,
                ..Holdings::default()
            },
            Holdings {
                bank_store: true,
                ..Holdings::default()
            },
            Holdings {
                incomplete: true,
                ..Holdings::default()
            },
        ] {
            assert!(!h.nothing_recorded(), "{h:?}");
        }
        assert!(sheets_unreadable(LoadState::NoneReadable));
        assert!(!sheets_unreadable(LoadState::NoneFound));
        assert!(
            created_line("C:/papers").contains("the data folder C:/papers was created just now")
        );
    }

    #[test]
    fn the_brief_holds_counts_and_names_within_its_budget() {
        let f = BriefFacts {
            held: holding(3),
            areas: names(&["auto", "wohnen"]),
            subjects: 1,
            projects: names(&["move-2027"]),
            unread_chats: 2,
            unread_since: Some("2026-12-01T08:00:00Z".into()),
            refused_chats: 1,
            bank_ends: Some("2026-11-30".into()),
            created: None,
        };
        assert_eq!(
            render_brief(&f),
            format!(
                "europenny holds: 1 subject in 2 areas (auto, wohnen); active projects: move-2027.\nBehind: 2 chats not yet read since 2026-12-01 (session_queue); 1 chat not registered (session_queue); bank data ends 2026-11-30.\n{BRIEF_RULE}"
            )
        );
        // Many long names: still within the budget, the rest counted.
        let many = BriefFacts {
            areas: (0..80)
                .map(|i| format!("area-with-a-long-name-{i}"))
                .collect(),
            projects: (0..80).map(|i| format!("project-{i}")).collect(),
            subjects: 900,
            unread_chats: 12,
            created: Some("C:/a/folder/with/a/long/name".into()),
            held: Holdings {
                incomplete: true,
                ..f.held
            },
            ..f.clone()
        };
        let text = render_brief(&many);
        assert!(text.chars().count() <= BRIEF_CHARS, "{text}");
        assert!(
            text.contains("more") && text.ends_with(BRIEF_RULE),
            "{text}"
        );
        assert!(text.contains("12 chats not yet read"), "{text}");
        // Nothing recorded: one line saying how a session starts.
        assert_eq!(render_brief(&BriefFacts::default()), NOTHING_RECORDED);
        assert!(!NOTHING_RECORDED.contains('\n'));
        let chats_only = BriefFacts {
            unread_chats: 1,
            ..BriefFacts::default()
        };
        assert!(render_brief(&chats_only).starts_with(NOTHING_RECORDED));
        assert!(!render_brief(&chats_only).contains(BRIEF_RULE));
        // A part that could not be read is never "nothing recorded".
        let unread = BriefFacts {
            held: Holdings {
                incomplete: true,
                ..Holdings::default()
            },
            ..BriefFacts::default()
        };
        let t = render_brief(&unread);
        assert!(
            t.starts_with(NOT_READ_IN_FULL) && !t.contains(NOTHING_RECORDED),
            "{t}"
        );
        // A folder made just now is said first.
        let fresh = BriefFacts {
            created: Some("C:/papers".into()),
            ..BriefFacts::default()
        };
        let t = render_brief(&fresh);
        assert!(
            t.starts_with("europenny: the data folder C:/papers was created just now"),
            "{t}"
        );
        assert!(t.ends_with(NOTHING_RECORDED), "{t}");
        for t in [render_brief(&many), render_brief(&chats_only), t] {
            assert!(!t.contains(['\u{2013}', '\u{2014}']));
        }
    }

    /// The fixture data: counts and names only, never an amount, a
    /// deadline, a finding or a counterparty, and fast enough for the
    /// 10 second hook budget at a session's start.
    #[test]
    fn the_brief_of_the_fixture_data_is_quick_and_says_no_matter() {
        let env = env();
        let ctx = env.ctx();
        let started = std::time::Instant::now();
        let text = start_brief(&ctx, false).unwrap();
        let took = started.elapsed();
        eprintln!("start brief on the fixture data took {took:?}:\n{text}");
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
        assert!(text.chars().count() <= BRIEF_CHARS, "{text}");
        assert!(text.starts_with("europenny holds: "), "{text}");
        assert!(text.contains("bank data ends 2026-11-30"), "{text}");
        // No amount, no counterparty, no finding.
        let fb = ctx.facts().unwrap();
        for s in fb.subjects() {
            for c in &s.counterparties {
                assert!(!text.contains(c.as_str()), "{c}: {text}");
            }
        }
        for bad in ["EUR", ",00", ".00", "ALERT", "overdue", "due "] {
            assert!(!text.contains(bad), "{bad}: {text}");
        }
    }

    fn ctx_of<'a>(
        settings: &'a crate::Settings,
        cache: &'a crate::BankCache,
        run: &'a crate::ServerRun,
    ) -> Ctx<'a> {
        Ctx {
            settings,
            today: d("2026-12-04"),
            now: "2026-12-04T08:00:00Z".into(),
            cache,
            run,
        }
    }

    /// A data folder used for the first time: every reading tool that
    /// needs no argument answers, none with an error, and the overview
    /// says that nothing is recorded yet and how a session starts.
    #[test]
    fn a_new_data_folder_answers_without_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("papers");
        assert!(europenny_sessions::ensure_data_dir(&data).unwrap());
        let cache = crate::BankCache::new();
        let run = crate::ServerRun::new();
        let settings = crate::Settings::new(&data);
        let ctx = ctx_of(&settings, &cache, &run);
        let args = serde_json::Map::new();
        for def in crate::tool_definitions() {
            let required = def.input_schema["required"]
                .as_array()
                .is_some_and(|r| !r.is_empty());
            if !def.read_only || required {
                continue;
            }
            let out = crate::call_tool(&ctx, def.name, Some(&args));
            eprintln!("--- {}\n{}", def.name, out.text);
            assert!(!out.is_error, "{}: {}", def.name, out.text);
        }
        let ov = crate::call_tool(&ctx, "overview", Some(&args)).text;
        assert!(
            ov.contains("nothing is recorded yet") && ov.contains("intake_guide"),
            "{ov}"
        );
        assert!(!ov.contains("created just now"), "{ov}");
        assert_eq!(start_brief(&ctx, false).unwrap(), NOTHING_RECORDED);
        // The server run that made the folder says so in the overview.
        let mut made = crate::Settings::new(&data);
        made.created_now = true;
        let ctx = ctx_of(&made, &cache, &run);
        let ov = crate::call_tool(&ctx, "overview", Some(&args)).text;
        assert!(ov.contains("was created just now"), "{ov}");
        assert!(
            start_brief(&ctx, true)
                .unwrap()
                .contains("was created just now")
        );
    }

    /// Sheets that are there but cannot be read, and a store that will
    /// not open: neither the brief nor the overview says "nothing is
    /// recorded"; the brief says the record could not be read in full,
    /// without an error text or a path.
    #[test]
    fn a_read_error_is_not_an_empty_record() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("papers");
        europenny_sessions::ensure_data_dir(&data).unwrap();
        let sheets = data.join("auto").join("akten");
        std::fs::create_dir_all(&sheets).unwrap();
        std::fs::write(sheets.join("broken.md"), "---\nnot: [a sheet\n---\n").unwrap();
        std::fs::write(data.join("_europenny").join("europenny.db"), "not a store").unwrap();
        let cache = crate::BankCache::new();
        let run = crate::ServerRun::new();
        let settings = crate::Settings::new(&data);
        let ctx = ctx_of(&settings, &cache, &run);
        let f = brief_facts(&ctx).unwrap();
        assert!(f.held.incomplete, "{f:?}");
        let text = start_brief(&ctx, false).unwrap();
        assert!(text.starts_with(NOT_READ_IN_FULL), "{text}");
        assert!(!text.contains("nothing is recorded"), "{text}");
        assert!(
            !text.contains("papers") && !text.contains("europenny.db"),
            "{text}"
        );
        let args = serde_json::Map::new();
        let ov = crate::call_tool(&ctx, "overview", Some(&args)).text;
        assert!(!ov.contains("nothing is recorded"), "{ov}");
    }

    /// Index entries for files in the tool's own folder, a hidden folder
    /// and the inbox: none of those is an area in the brief.
    #[test]
    fn the_tool_folder_and_the_inbox_are_never_areas() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("papers");
        europenny_sessions::ensure_data_dir(&data).unwrap();
        for path in [
            "_europenny/OPEN-ITEMS.md",
            ".notes/a.md",
            "eingang/scan.pdf",
            "wohnen/vertrag.md",
        ] {
            let entry = data.join("_europenny/index").join(format!("{path}.md"));
            std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
            std::fs::write(
                &entry,
                format!("---\npath: {path}\nkind: note\ntitle: A note\nsummary: Invented.\n---\n"),
            )
            .unwrap();
        }
        let cache = crate::BankCache::new();
        let run = crate::ServerRun::new();
        let settings = crate::Settings::new(&data);
        let ctx = ctx_of(&settings, &cache, &run);
        let roots: Vec<String> = ctx
            .index()
            .unwrap()
            .entries()
            .iter()
            .map(|e| e.root().to_string())
            .collect();
        assert!(roots.iter().any(|r| r == "_europenny"), "{roots:?}");
        assert!(roots.iter().any(|r| r == "eingang"), "{roots:?}");
        let f = brief_facts(&ctx).unwrap();
        assert_eq!(f.areas, ["wohnen"], "{f:?}");
        let text = start_brief(&ctx, false).unwrap();
        assert!(text.contains("in 1 area (wohnen)"), "{text}");
    }

    #[test]
    fn a_missing_folder_gives_no_brief_and_an_empty_one_says_so() {
        let cache = crate::BankCache::new();
        let run = crate::ServerRun::new();
        let settings = crate::Settings::new("no/such/folder");
        let ctx = ctx_of(&settings, &cache, &run);
        assert!(start_brief(&ctx, false).is_err());
        let empty = tempfile::tempdir().unwrap();
        let settings = crate::Settings::new(empty.path());
        let ctx = Ctx {
            settings: &settings,
            ..ctx
        };
        assert_eq!(start_brief(&ctx, false).unwrap(), NOTHING_RECORDED);
    }

    /// The sweep stores the brief; `mark` reads one small file. What it
    /// reads is held to the same bound again, and an old brief says its date.
    #[test]
    fn a_stored_brief_is_bounded_and_dated() {
        let built = "2026-12-20T08:00:00.000Z";
        let text =
            "europenny holds: 1 subject in 1 area (auto).\nBehind: bank data ends 2026-11-30.";
        let file = stored_brief_file(text, built);
        let s = parse_stored_brief(&file).unwrap();
        assert_eq!((s.built.as_str(), s.text.as_str()), (built, text));
        // Within a day: the brief as it is; later: as of which date.
        assert_eq!(stored_brief_text(&s, "2026-12-21T07:59:00.000Z"), text);
        let old = stored_brief_text(&s, "2026-12-21T08:00:00.000Z");
        assert!(
            old.starts_with("europenny: this summary is as of 2026-12-20;") && old.ends_with(text),
            "{old}"
        );
        // Not a stored brief: no header, a bad time, too long, control
        // characters, too many bytes.
        let long = "x".repeat(BRIEF_CHARS + 1);
        let huge = format!("{STORED_HEADER}{built}\n{}", "\n".repeat(5000));
        for bad in [
            text.to_string(),
            format!("{STORED_HEADER}yesterday\n{text}"),
            stored_brief_file(&long, built),
            stored_brief_file("a\u{1b}[31mb", built),
            stored_brief_file("", built),
            huge,
        ] {
            assert!(parse_stored_brief(&bad).is_none(), "{bad:?}");
        }
        // Stored and read back in a temporary data folder; a file larger
        // than the bound is not read.
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("papers");
        europenny_sessions::ensure_data_dir(&data).unwrap();
        assert!(read_stored_brief(&data).is_none());
        store_brief(&data, text, built).unwrap();
        assert_eq!(read_stored_brief(&data).unwrap(), s);
        assert!(store_brief(&data, &long, built).is_err());
        assert_eq!(read_stored_brief(&data).unwrap(), s, "the old one stands");
        std::fs::write(data.join(STORED_BRIEF_FILE), "y".repeat(5000)).unwrap();
        assert!(read_stored_brief(&data).is_none());
        let left = std::fs::read_dir(data.join("_europenny/sessions"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".tmp-")
            })
            .count();
        assert_eq!(left, 0);
    }
}
