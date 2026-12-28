//! The session guide: how a reading session writes a note. Static text
//! and the areas of the data folder.

use crate::error::SessionError;
use crate::project::{all_areas, read_projects};

/// The guide without the area list.
pub const SESSION_GUIDE: &str = "How to note a chat session
1. session_queue: unread sessions; take them in order.
2. session_digest shows one from the end. Keep its stamp.
3. One session_note per session with the stamp. It covers messages after those noted, up to the stamp; do not repeat their records, but (attended) add one for an earlier message that has none, or settles to one. reread: true (attended) replaces the session's whole note; not for adding.

Worth a record: only what would change how a later chat, that knows nothing of this one, advises or acts: a choice, a preference, a limit, something settled. A lasting fact about the person too, even said in passing (height, size, allergy, family, what they own): kind fact, with the word a later chat would search for (\"height\") in topic and text. Not an instruction for now, a go-ahead for one step, an order or message sent: log line or nowhere. When in doubt, no record: nothing: true is the normal result.

A note (TOML, or the tool's fields):
session = \"<id>\"
stamp = \"<from the digest>\"
[[resolutions]]
area = \"auto\"
kind = \"decision\" # decision, fact or answer
topic = \"lease-end\" # kebab-case
text = \"Returns the car when the lease ends.\"
quote = \"Wir geben das Auto am Ende zurueck.\"
position = 4
[[log]]
area = \"auto\"
done = \"Compared lease offers.\"
open = \"Ask for the return date.\"
A fact adds subject, key, value, unit. \"Paid\", \"done\": same turn, with settles = [\"<sheet or file> | <date>\"]. Same matter as a current topic: replaces = \"<its id>\".
text summarises the person's quote, never the assistant's words. A day: due on a strand; a month alone, or elsewhere: words in open.

Strands: in a project, what outlives the week or someone waits for gets a name, reused from the card; a new one needs open. One [[log]] each:
strand = \"audit-export\"; position = the typed message it rests on or that led to the work; waits_for = \"me\" (the person, not you) or a name; to = who it is for; due = a day, a target unless due_is = \"agreed\" or \"set\" (from outside), with their words as quote or a filed paper as source. \"Could we try for Monday? Only a goal, nothing fixed.\" is a target.
Only the person ends one: ended = true, their words as quote. \"Done for today\", \"not yet\", half finished end nothing; handed over is waits_for, not ended: in doubt ask them. Unattended: only done, open. \"unconfirmed\": ask them, then a line with hint_settled = true.
Starting work: search other projects by problem, technique, product; name at most one real hit.

Quotes:
- whole sentences of the typed message at position, copied exactly;
- a message up to 200 characters whole, a closing question aside;
- no question; never pasted or injected text.
A question after it asks for a yes (\"right?\") or limits it, or you doubt they decided it: propose = true. Only the person answers that (decision_confirm).

Areas: the roles, projects/<slug>, and general only for what belongs to no role and no project. A parked or done project still takes notes.
Projects: one undertaking across sessions (a move, something being built). A one-off matter goes to its role. When it came up in an earlier session (decisions, search), set it up with those d-... ids as evidence: new_projects = [{slug, title, goal, where, evidence, area}] plus the person's decision on it, or project_set action create with ids of two sessions. If the person calls it one, send quote and position (attended). Without evidence nothing is set up. An unwanted one the person sets to done, reason \"not a project\".";

/// The most characters of the whole guide.
const GUIDE_MAX_CHARS: usize = 3_600;

/// The guide with the areas of this data folder; past the length the guide
/// keeps, the last project areas are counted instead of named.
pub fn session_guide(cfg: &europenny_intake::IntakeConfig) -> Result<String, SessionError> {
    let projects = read_projects(cfg.require_data()?)?;
    let mut names = all_areas(cfg, &projects);
    let mut hidden = 0;
    loop {
        let more = if hidden > 0 {
            format!("; {hidden} more: see projects")
        } else {
            String::new()
        };
        let text = format!("{SESSION_GUIDE}\nAreas here: {}{more}\n", names.join(", "));
        if text.chars().count() <= GUIDE_MAX_CHARS || names.len() <= 1 {
            return Ok(text);
        }
        names.pop();
        hidden += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guide_is_short_and_names_the_areas() {
        assert!(
            SESSION_GUIDE.chars().count() <= 3_500,
            "{}",
            SESSION_GUIDE.chars().count()
        );
        assert!(!SESSION_GUIDE.contains(['\u{2013}', '\u{2014}']));
        for want in [
            "would change how a later chat, that knows nothing of this one",
            "When in doubt, no record: nothing: true is the normal result",
            "even said in passing (height,",
            "the word a later chat would search for (\"height\") in topic and text",
            "never the assistant's words",
            "parked or done project still takes notes",
            "general only for what belongs to no role and no project",
            "a month alone, or elsewhere: words in open",
            "Only the person ends one",
            "(the person, not you)",
            "Only a goal, nothing fixed",
            "half finished end nothing; handed over is waits_for, not ended: in doubt ask them",
            "asks for a yes (\"right?\") or limits it, or you doubt they decided it: propose = true",
            "Only the person answers that (decision_confirm)",
            "at most one real hit",
            "came up in an earlier session",
            "A one-off matter goes to its role",
            "add one for an earlier message that has none",
            "replaces the session's whole note; not for adding",
            "\"not a project\"",
            "action create",
            "Without evidence nothing is set up",
            "take them in order",
            "something being built",
        ] {
            assert!(SESSION_GUIDE.contains(want), "{want}");
        }
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("auto/akten")).unwrap();
        let cfg = europenny_intake::IntakeConfig::new(tmp.path());
        let g = session_guide(&cfg).unwrap();
        assert!(g.ends_with("Areas here: general, auto\n"), "{g}");
        assert!(g.chars().count() < GUIDE_MAX_CHARS);
        // Many projects: the list is cut and says how many more.
        let many: Vec<crate::Project> = (0..80)
            .map(|i| crate::Project {
                slug: format!("a-rather-long-project-name-{i:02}"),
                title: "T".into(),
                goal: "G".into(),
                state: crate::ProjectState::Active,
                since: "2026-12-19T00:00:00Z".into(),
                ended: None,
                began: None,
                finished: None,
                where_: Vec::new(),
                created_by: None,
                session: None,
                end_reason: None,
                distinct_from: Vec::new(),
                history: Vec::new(),
                evidence: Vec::new(),
                origin: None,
            })
            .collect();
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        std::fs::write(
            tmp.path().join("_europenny/projects.md"),
            crate::render_projects(&many),
        )
        .unwrap();
        let g = session_guide(&cfg).unwrap();
        assert!(
            g.chars().count() <= GUIDE_MAX_CHARS,
            "{}",
            g.chars().count()
        );
        assert!(g.contains("more: see projects"), "{g}");
        assert!(g.contains("general, auto, projects/a-rather-long-project-name-00"));
        // The worked example is a draft the note accepts in shape.
        let toml_part: String = SESSION_GUIDE
            .lines()
            .skip_while(|l| !l.starts_with("session = "))
            .take_while(|l| !l.starts_with("A fact adds"))
            .collect::<Vec<_>>()
            .join("\n");
        let d: crate::NoteDraft = toml::from_str(&toml_part).unwrap();
        assert!(
            crate::draft_problems(&d)
                .iter()
                .all(|p| !p.contains("resolution")),
            "{:?}",
            crate::draft_problems(&d)
        );
    }
}
