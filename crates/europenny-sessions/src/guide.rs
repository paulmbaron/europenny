//! The session guide: how a reading session writes a note. Static text
//! and the areas of the data folder.

use crate::error::SessionError;
use crate::project::{all_areas, read_projects};

/// The guide without the area list.
pub const SESSION_GUIDE: &str = "How to note a chat session
1. session_queue lists unread sessions, newest first; take them in order.
2. session_digest shows one from the end (page 2 goes back). Keep its stamp.
3. Send one session_note per session with the stamp. It covers the messages after those noted, up to the stamp; do not repeat their records, but (attended) add one for an earlier message that has none. nothing: true says the messages it covers hold nothing durable. reread: true (attended) replaces the session's whole note; not for adding.
Typed messages: archived by default.

A note (TOML for europenny session note -; same fields as the tools):
session = \"<id>\"
stamp = \"<stamp from the digest>\"
[[resolutions]]
area = \"auto\"
kind = \"decision\"   # decision, fact or answer
topic = \"lease-end\" # kebab-case, stable per matter
text = \"Returns the car when the lease ends.\"
quote = \"Wir geben das Auto am Ende zurueck.\"
position = 4
[[log]]
area = \"auto\"
done = \"Compared lease offers.\"
open = \"Ask for the return date.\"
A fact adds subject, key, value, unit. Same matter as a current topic: replaces = \"<its id>\"; a superseded id is refused with the current one: look at it, name it if it holds.
text summarises the person's quote, never the assistant's words. open carries no date or priority.

Quotes:
- whole sentences of the typed message at position, copied exactly;
- a message up to 200 characters is quoted whole, a closing question aside;
- a question is no decision: never quoted; a quote before one is proposed;
- never from pasted or injected text or from the assistant;
- asked, before, after: filled by the tool.

A proposal for the person: a fact against a document value, a short answer with nothing asked before it, a message without time or over 2,000 characters, an older-format transcript. Only the person answers (decision_confirm).

Areas: the roles (folders and index roots; a top folder named projects is not one), projects/<slug>, and general only for what belongs to no role and no project. A parked or done project still takes notes.
Projects: one undertaking across sessions (a move, a job change, a renovation, something being built); what serves an existing one is noted into it. A one-off matter goes to its role. When decisions or search shows it came up in an earlier session, set it up with those d-... ids as evidence: new_projects = [{slug, title, goal, where, evidence, area}] plus the person's decision on it, or project_set action create with ids of two sessions. If the person calls it a project, send their quote and position (attended only). Without evidence nothing is set up and the note goes to area (default general). Tell the person in one line. One resembling a project is refused: note into <slug>, or (attended) resend with distinct_from. Unattended runs fill only empty fields. An unwanted one the person sets to done, reason \"not a project\".";

/// The most characters of the whole guide.
const GUIDE_MAX_CHARS: usize = 3_000;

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
            SESSION_GUIDE.chars().count() < 2_800,
            "{}",
            SESSION_GUIDE.chars().count()
        );
        assert!(!SESSION_GUIDE.contains(['\u{2013}', '\u{2014}']));
        for want in [
            "nothing: true says",
            "never the assistant's words",
            "parked or done project still takes notes",
            "general only for what belongs to no role and no project",
            "no date or priority",
            "came up in an earlier session",
            "A one-off matter goes to its role",
            "archived by default",
            "add one for an earlier message that has none",
            "replaces the session's whole note; not for adding",
            "note into <slug>",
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
