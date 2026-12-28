//! `setup`: the guided start. Without arguments the guide for the chat and
//! how far the set-up is, and nothing is changed; with `past_days`, on the
//! person's yes, the chats of that many days back are read as well.

use europenny_sessions::{
    ArchiveSweep, Check, Client, MAX_PAST_DAYS, POINTER_BLOCK, POINTER_ITEM, Past,
    SWEEP_ARCHIVE_BYTES, Standing, chats_waiting, now_text, read_past, setup_checks, sweep_with,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::context::{Ctx, Settings};
use crate::tools::{Format, ToolDef, format_of, schema, to_json};

/// What the chat follows to set europenny up with the person.
pub const SETUP_GUIDE: &str = include_str!("setup_guide.md");

/// Most warnings of the sweep an answer names.
const MAX_WARNINGS: usize = 3;

pub(crate) fn definition() -> ToolDef {
    ToolDef {
        name: "setup",
        description: "Set europenny (Penny) up with the person: on \"set up Penny\" or a like wish, call it without arguments and follow the guide it returns; under it stands what is done and what is missing. That changes nothing. With past_days, chats from before the install are read too: it changes from when on chats are read, looks for them and says how many wait.",
        input_schema: schema(
            json!({
                "past_days": {"type": "integer", "minimum": 1, "maximum": MAX_PAST_DAYS, "description": "Only on the person's yes in this chat: read their chats of the last so many days too, and copy what they typed there. It never makes less be read; chats already noted stay as they are."},
            }),
            &[],
        ),
        read_only: false,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupArgs {
    past_days: Option<i64>,
    format: Option<String>,
}

/// Why `setup` does nothing in a reading run (`run`). A pure decision.
fn run_refusal(run: bool) -> Option<String> {
    run.then(|| {
        format!(
            "setup is not available: {} is set, which marks a run without the person; nothing was changed",
            europenny_sessions::RUN_ENV
        )
    })
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What the record holds, as the start brief counts it.
fn record_check(ctx: &Ctx<'_>) -> Check {
    const ITEM: &str = "record";
    let f = match crate::brief::brief_facts(ctx) {
        Ok(f) => f,
        Err(why) => return Check::new(ITEM, Standing::NotKnown, why),
    };
    if f.held.incomplete {
        return Check::new(
            ITEM,
            Standing::NotKnown,
            "a part of it could not be read; overview says which",
        );
    }
    let mut text = [
        counted(f.decisions, "decision or fact", "decisions and facts"),
        counted(f.held.projects, "active project", "active projects"),
        counted(f.held.sheets, "paper", "papers"),
    ]
    .join(", ");
    if f.held.entries > 0 {
        text.push_str(&format!(
            ", {}",
            counted(f.held.entries, "other file", "other files")
        ));
    }
    if f.held.bank_store {
        text.push_str(", bank data");
    }
    let state = if f.is_empty() {
        Standing::Missing
    } else {
        Standing::Done
    };
    Check::new(ITEM, state, text)
}

fn checks(ctx: &Ctx<'_>) -> Vec<Check> {
    let s = ctx.settings;
    let mut out = vec![record_check(ctx)];
    out.extend(setup_checks(&s.data_dir, &s.outside, &now_text()));
    out
}

/// The data folder as the commands of the guide take it.
fn data_folder(ctx: &Ctx<'_>) -> String {
    let d = &ctx.settings.data_dir;
    europenny_intake::shown(&std::path::absolute(d).unwrap_or_else(|_| d.clone()))
}

/// The pointer's text, when a client lacks it.
fn missing_pointer(checks: &[Check]) -> Option<&'static str> {
    checks
        .iter()
        .any(|c| c.item.starts_with(POINTER_ITEM) && c.state == Standing::Missing)
        .then_some(POINTER_BLOCK)
}

/// What the sweep after [`read_past`] says of the copy it takes.
fn copy_line(a: &ArchiveSweep) -> Option<String> {
    if a.off {
        return Some(
            "No copy of them is kept ([sessions] archive = false): each is read while its client still has it."
                .into(),
        );
    }
    (a.remaining > 0).then(|| {
        format!(
            "Not all of them are looked through yet: one sweep reads about {} MB, and {} still to come. Every chat that starts goes on with it, or `europenny session sweep --data <folder> --report` now. Until then the number above can be too high, and search does not find their words.",
            SWEEP_ARCHIVE_BYTES / (1024 * 1024),
            counted(a.remaining, "chat is", "chats are")
        )
    })
}

/// What was changed, in words. A pure function.
fn past_text(
    days: i64,
    p: &Past,
    waiting: Result<&[(Client, usize)], &str>,
    sweep: Result<&ArchiveSweep, &str>,
) -> String {
    let mut s = String::new();
    if p.configured {
        s.push_str("Nothing was changed: [sessions] roots in _europenny/europenny.toml names the folders whose chats are read, and these are read whole, past chats included. Chats in a folder not named there stay as the status says.\n");
    } else if p.no_folder && !p.kept {
        s.push_str("No chat folder is known yet, and the yes could not be kept. Open a Claude Code chat, then say it again.\n");
    } else if p.no_folder {
        s.push_str(&format!(
            "No chat folder is known yet. The yes is kept: the first one found is read from {} on. Open a new Claude Code or Codex chat, then its folder is found.\n",
            p.since.get(..10).unwrap_or(&p.since)
        ));
    } else if p.roots + p.chats > 0 {
        s.push_str(&format!(
            "Chats of the last {days} days are read now, those from before the install too.\n"
        ));
    } else {
        s.push_str(&format!(
            "Nothing had to be changed: every chat folder known here is read from {days} days ago or earlier already.\n"
        ));
    }
    if p.noted > 0 {
        s.push_str(&format!(
            "{} already noted {} start.\n",
            counted(p.noted, "chat", "chats"),
            if p.noted == 1 {
                "keeps its"
            } else {
                "keep their"
            }
        ));
    }
    if !p.left_out.is_empty() {
        s.push_str(&format!(
            "Left alone, as the person leaves it out ([sessions] leave_out): {}.\n",
            p.left_out.join(", ")
        ));
    }
    if let Err(why) = sweep {
        s.push_str(&format!(
            "The search for these chats did not run through ({why}); the next chat that starts does it, or call this again.\n"
        ));
    }
    match waiting {
        Err(why) => s.push_str(&format!("How many chats wait is not known: {why}\n")),
        Ok([]) => s.push_str("No chat is registered yet.\n"),
        Ok(w) => {
            let each: Vec<String> = w
                .iter()
                .map(|(c, n)| format!("{} {n}", c.label()))
                .collect();
            s.push_str(&format!(
                "Chats waiting to be read: {} (session_queue).\n",
                each.join(", ")
            ));
        }
    }
    if let Some(l) = sweep.ok().and_then(copy_line) {
        s.push_str(&l);
        s.push('\n');
    }
    s
}

/// The sweep after the time moved: it also stores the start brief, as every
/// sweep does.
fn sweep_now(ctx: &Ctx<'_>) -> Result<(ArchiveSweep, Vec<String>), String> {
    let s: &Settings = ctx.settings;
    let now = now_text();
    let r = sweep_with(&s.data_dir, &now, false, &s.outside, &mut || {
        if let Ok(f) = crate::brief::brief_facts(ctx) {
            let _ = crate::brief::store_brief(&s.data_dir, &f, &now);
        }
    })
    .map_err(|e| e.to_string())?;
    let mut warnings = r.warnings;
    warnings.extend(r.archive.warnings.iter().cloned());
    if let Err(e) = crate::handed::settle_handed_over(ctx) {
        warnings.push(format!("documents handed over were not compared: {e}"));
    }
    Ok((r.archive, warnings))
}

pub(crate) fn setup_tool(ctx: &Ctx<'_>, a: SetupArgs) -> Result<String, String> {
    if let Some(why) = run_refusal(ctx.settings.reading_run) {
        return Err(why);
    }
    let format = format_of(a.format.as_deref())?;
    let Some(days) = a.past_days else {
        let checks = checks(ctx);
        return match format {
            Format::Json => to_json(&json!({"guide": SETUP_GUIDE,
                "data_folder": data_folder(ctx), "status": checks,
                "pointer_block": missing_pointer(&checks)})),
            Format::Text => Ok(format!(
                "{}\n\n{}",
                SETUP_GUIDE.trim_end(),
                status_text(&data_folder(ctx), &checks)
            )),
        };
    };
    let s = ctx.settings;
    let past = read_past(&s.data_dir, days, &now_text(), &s.outside).map_err(|e| e.to_string())?;
    let sweep = sweep_now(ctx);
    let waiting = chats_waiting(&s.data_dir).map_err(|e| e.to_string());
    let mut warnings = past.warnings.clone();
    if let Ok((_, w)) = &sweep {
        warnings.extend(w.iter().cloned());
    }
    let archive = sweep.as_ref().map(|(a, _)| a).map_err(String::as_str);
    let checks = checks(ctx);
    if format == Format::Json {
        let waiting: Value = match &waiting {
            Ok(w) => w
                .iter()
                .map(|(c, n)| (c.as_str().to_string(), json!(n)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            Err(e) => json!({"error": e}),
        };
        return to_json(&json!({
            "past": past,
            "waiting": waiting,
            "sweep_error": archive.err(),
            "still_to_copy": archive.ok().map(|a| a.remaining),
            "warnings": warnings,
            "data_folder": data_folder(ctx),
            "status": checks,
            "pointer_block": missing_pointer(&checks),
        }));
    }
    let mut out = past_text(
        days,
        &past,
        waiting.as_deref().map_err(String::as_str),
        archive,
    );
    for w in warnings.iter().take(MAX_WARNINGS) {
        out.push_str(&format!("warning: {}\n", europenny_facts::one_line(w)));
    }
    if warnings.len() > MAX_WARNINGS {
        out.push_str(&format!(
            "and {} more warnings (format: \"json\")\n",
            warnings.len() - MAX_WARNINGS
        ));
    }
    out.push('\n');
    out.push_str(&status_text(&data_folder(ctx), &checks));
    Ok(out)
}

fn status_text(folder: &str, checks: &[Check]) -> String {
    let mut s = format!("Status:\n- data folder: {folder}\n");
    for c in checks {
        s.push_str(&format!("- {}\n", c.render()));
    }
    if let Some(block) = missing_pointer(checks) {
        s.push_str(&format!("\nThe block for the pointer:\n{block}\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::context::ToolProfile;
    use crate::server::EuropennyServer;
    use crate::tools::ToolOutput;
    use europenny_sessions::{ClientHomes, Outside};

    struct World {
        _tmp: tempfile::TempDir,
        data: PathBuf,
        claude: PathBuf,
        state: Option<PathBuf>,
    }

    impl World {
        fn new() -> World {
            let tmp = tempfile::tempdir().unwrap();
            let data = tmp.path().join("data");
            europenny_sessions::ensure_data_dir(&data).unwrap();
            World {
                claude: tmp.path().join("claude"),
                state: Some(tmp.path().join("state")),
                data,
                _tmp: tmp,
            }
        }

        fn call(&self, profile: ToolProfile, args: Value) -> ToolOutput {
            let mut s = Settings::new(&self.data);
            s.profile = profile;
            s.outside = Outside {
                claude: Some(self.claude.clone()),
                homes: ClientHomes::none(),
                state: self.state.clone(),
            };
            EuropennyServer::new(s).call_now("setup", args.as_object())
        }

        /// A chat of ten days ago, and the hook of one that runs now.
        fn chats(&self) {
            let old = chrono::Utc::now() - chrono::TimeDelta::days(10);
            let put = |id: &str, at: chrono::DateTime<chrono::Utc>| {
                let p = self.claude.join("projects/p").join(format!("{id}.jsonl"));
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                let line = json!({"type": "user", "timestamp": at.to_rfc3339(),
                    "isSidechain": false,
                    "origin": {"kind": "human", "promptSource": "typed"},
                    "message": {"role": "user", "content": "The lamp stays green."}});
                std::fs::write(&p, format!("{line}\n")).unwrap();
                let f = std::fs::File::options().write(true).open(&p).unwrap();
                f.set_modified(at.into()).unwrap();
                p
            };
            put("s-old", old);
            let p = put("s-now", chrono::Utc::now());
            let hook = json!({"session_id": "s-now", "transcript_path": p,
                "hook_event_name": "SessionStart"});
            let now = now_text();
            europenny_sessions::mark(&self.data, hook.to_string().as_bytes(), &now, false).unwrap();
        }
    }

    #[test]
    fn the_guide_is_short_and_plain() {
        assert!(SETUP_GUIDE.chars().count() <= 4_500);
        assert!(!SETUP_GUIDE.contains(['\u{2013}', '\u{2014}']));
        assert!(!SETUP_GUIDE.trim().is_empty());
    }

    #[test]
    fn without_arguments_it_says_how_far_it_is() {
        let w = World::new();
        w.chats();
        let listed = |d: &Path| std::fs::read_dir(d).unwrap().count();
        let dir = w.data.join("_europenny/sessions");
        let before = listed(&dir);
        let out = w.call(ToolProfile::Full, json!({}));
        assert!(!out.is_error, "{}", out.text);
        assert!(out.text.starts_with(SETUP_GUIDE.trim_end()));
        for want in [
            "- record: missing: 0 decisions and facts, 0 active projects, 0 papers\n",
            "- past chats, Claude Code: missing: read from ",
            "; 1 chat file of the last 30 days lies before that\n",
            "- pointer, Claude Code: missing: ",
            "- background: missing: ",
        ] {
            assert!(out.text.contains(want), "{want}: {}", out.text);
        }
        assert_eq!(listed(&dir), before);
        let v = w.call(ToolProfile::Full, json!({"format": "json"})).text;
        let v: Value = serde_json::from_str(&v).unwrap();
        assert_eq!(v["guide"], SETUP_GUIDE);
        assert_eq!(v["status"][0]["state"], "missing");
        // The guide sends the chat to the block under the status, and to
        // commands that take the folder.
        assert!(SETUP_GUIDE.contains("the block under the status"));
        let folder = v["data_folder"].as_str().unwrap();
        assert!(Path::new(folder).is_absolute());
        assert!(
            out.text
                .contains(&format!("Status:\n- data folder: {folder}\n"))
        );
        assert!(out.text.trim_end().ends_with(POINTER_BLOCK));
        assert_eq!(v["pointer_block"], POINTER_BLOCK);
        std::fs::write(w.claude.join("CLAUDE.md"), POINTER_BLOCK).unwrap();
        let out = w.call(ToolProfile::Full, json!({}));
        assert!(!out.text.contains(POINTER_BLOCK), "{}", out.text);
    }

    /// Nobody has a chat yet: the yes is kept and said to be.
    #[test]
    fn a_yes_without_a_chat_folder_is_not_lost() {
        let w = World::new();
        let out = w.call(ToolProfile::Full, json!({"past_days": 30})).text;
        assert!(
            out.contains("No chat folder is known yet. The yes is kept"),
            "{out}"
        );
        assert!(!out.contains("Nothing had to be changed"));
        // Where it cannot be kept, that is said instead.
        let mut none = World::new();
        none.state = None;
        let said = none.call(ToolProfile::Full, json!({"past_days": 30})).text;
        assert!(
            said.contains("Open a Claude Code chat, then say it again")
                && !said.contains("The yes is kept"),
            "{said}"
        );
        w.chats();
        let out = w.call(ToolProfile::Full, json!({"past_days": 30})).text;
        assert!(!out.contains("No chat folder"), "{out}");
        assert!(out.contains("Claude Code 2 "), "{out}");
    }

    #[test]
    fn noted_chats_are_said_to_keep_their_start() {
        let p = |noted| {
            past_text(
                30,
                &Past {
                    noted,
                    ..Past::default()
                },
                Ok(&[]),
                Err("x"),
            )
        };
        assert!(p(1).contains("1 chat already noted keeps its start."));
        assert!(p(2).contains("2 chats already noted keep their start."));
        assert!(!p(0).contains("already noted"));
    }

    /// A server that does not offer the tool does not name it.
    #[test]
    fn only_the_full_profile_names_setup() {
        use rmcp::ServerHandler as _;
        let w = World::new();
        for (profile, named) in [
            (ToolProfile::Full, true),
            (ToolProfile::ReadOnly, false),
            (ToolProfile::Unattended, false),
        ] {
            let mut s = Settings::new(&w.data);
            s.profile = profile;
            let server = EuropennyServer::new(s);
            let o = server.call_now("overview", None).text;
            assert!(o.contains("nothing is on file yet"), "{o}");
            assert_eq!(o.contains("(setup)"), named, "{profile:?}: {o}");
            let i = server.get_info().instructions.unwrap();
            assert_eq!(i.contains("setup"), named, "{profile:?}");
        }
    }

    #[test]
    fn past_days_says_how_many_chats_wait() {
        let w = World::new();
        w.chats();
        let out = w.call(ToolProfile::Full, json!({"past_days": 30}));
        assert!(!out.is_error, "{}", out.text);
        for want in [
            "Chats of the last 30 days are read now",
            "Chats waiting to be read: Claude Code 2 (session_queue).",
            "- past chats, Claude Code: done: ",
        ] {
            assert!(out.text.contains(want), "{want}: {}", out.text);
        }
        assert!(!out.text.contains("Placeholder"));
        let again = w.call(ToolProfile::Full, json!({"past_days": 30}));
        assert!(again.text.starts_with("Nothing had to be changed"));
        let v = w.call(
            ToolProfile::Full,
            json!({"past_days": 30, "format": "json"}),
        );
        let v: Value = serde_json::from_str(&v.text).unwrap();
        assert_eq!(v["waiting"]["claude-code"], 2);
        assert_eq!(v["still_to_copy"], 0);
        for bad in [json!({"past_days": 0}), json!({"past_days": 366})] {
            assert!(w.call(ToolProfile::Full, bad).is_error);
        }
    }

    /// The guide sends the person to a new chat right after the first notes.
    #[test]
    fn the_next_chat_knows_what_was_just_noted() {
        let w = World::new();
        w.chats();
        w.call(ToolProfile::Full, json!({"past_days": 30}));
        let stored = || crate::brief::read_stored_brief(&w.data).unwrap().facts;
        assert!(stored().is_empty());
        let mut s = Settings::new(&w.data);
        s.outside.homes = ClientHomes::none();
        let server = EuropennyServer::new(s);
        let call = |name: &str, args: Value| {
            let out = server.call_now(name, args.as_object());
            assert!(!out.is_error, "{}", out.text);
            out.text
        };
        let d = call("session_digest", json!({"session": "s-old"}));
        let stamp = d
            .split_once("stamp: ")
            .unwrap()
            .1
            .split(' ')
            .next()
            .unwrap();
        call(
            "session_note",
            json!({"session": "s-old", "stamp": stamp, "resolutions": [{
                "area": "general", "kind": "decision", "topic": "lamp",
                "text": "The lamp stays green.", "quote": "The lamp stays green.",
                "position": 1}]}),
        );
        assert_eq!(stored().decisions, 1);
        assert_eq!(stored().unread_chats, 1);
    }

    #[test]
    fn only_with_the_person() {
        let w = World::new();
        for p in [ToolProfile::ReadOnly, ToolProfile::Unattended] {
            for args in [json!({}), json!({"past_days": 3})] {
                let out = w.call(p, args);
                assert!(out.is_error && out.text.starts_with("setup is not available"));
            }
        }
        assert!(run_refusal(false).is_none());
        assert!(run_refusal(true).unwrap().contains("nothing was changed"));
    }

    #[test]
    fn a_record_that_cannot_be_read_is_not_known() {
        let w = World::new();
        std::fs::write(
            w.data.join("_europenny/europenny.db"),
            b"no database at all",
        )
        .unwrap();
        let out = w.call(ToolProfile::Full, json!({}));
        assert!(out.text.contains("- record: not known: "), "{}", out.text);
    }

    #[test]
    fn what_is_still_to_come_is_said() {
        let p = Past {
            roots: 1,
            left_out: vec!["Codex"],
            ..Past::default()
        };
        let a = ArchiveSweep {
            remaining: 7,
            ..ArchiveSweep::default()
        };
        let t = past_text(30, &p, Ok(&[(Client::ClaudeCode, 9)]), Ok(&a));
        assert!(t.contains("32 MB, and 7 chats are still to come"), "{t}");
        assert!(t.contains("leaves it out") && t.contains("Claude Code 9"));
        let off = ArchiveSweep {
            off: true,
            ..ArchiveSweep::default()
        };
        let t = past_text(30, &p, Ok(&[]), Ok(&off));
        assert!(t.contains("No copy") && t.contains("No chat is registered"));
        let t = past_text(30, &p, Err("why"), Err("busy"));
        assert!(t.contains("did not run through (busy)") && t.contains("not known: why"));
        let whole = Past {
            configured: true,
            ..Past::default()
        };
        assert!(past_text(30, &whole, Ok(&[]), Ok(&a)).starts_with("Nothing was changed"));
    }
}
