//! The session guide: how a reading session writes a note. Static text
//! and the areas of the data folder.

use crate::error::SessionError;
use crate::project::{all_areas, read_projects};

/// The guide without the area list.
pub const SESSION_GUIDE: &str = "How to note a chat session
1. session_queue lists unread sessions, newest first. Take them in that order.
2. session_digest shows one from the end backwards; page 2 goes further back. Keep its stamp.
3. Send one session_note per session with the stamp. A note covers the messages after those marked (already noted), up to the stamp; their records stay as they are, so do not repeat them. nothing: true says the messages it covers hold nothing durable. reread: true (full profile) covers the whole transcript again.

A note (TOML for europenny session note -, the same fields as tool arguments):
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
As arguments: {\"session\": \"<id>\", \"stamp\": \"<stamp>\", \"resolutions\": [{\"area\": \"auto\", \"kind\": \"decision\", \"topic\": \"lease-end\", \"text\": \"...\", \"quote\": \"...\", \"position\": 4}], \"log\": [{\"area\": \"auto\", \"done\": \"...\"}]}. A fact adds subject, key, value, unit.
text summarises the person's quote, never the assistant's words. open carries no date or priority: deadlines live in sheets and index entries.

Quotes:
- whole sentences of the typed message at position, copied exactly;
- a message up to 200 characters is quoted whole;
- a quote ending with a question mark is refused: a question is not a decision;
- never from pasted or injected text or from the assistant;
- asked, before and after are filled by the tool; do not send them.

Becomes a proposal for the person: a fact against a document value, a short answer with nothing asked before it, a message without time, a message over 2,000 characters, an older-format transcript. Only the person answers (decision_confirm).

Areas: the roles (folders and index roots; a top folder named projects is not one), projects/<slug>, and general only for what belongs to no role and no project. A parked or done project still takes notes.
Projects: a goal and an end, more than one chat or step (a purchase, a move, a build). Not a one-off answer, not a standing role such as insurance or tax: those are areas. When the person takes one on, set it up without asking (note new_projects = [{slug, title, goal, where}], or project_set action create; change edits) and tell them in one line. One resembling a project is refused: note into it, or (attended) resend with distinct_from. Unattended runs fill only empty fields; one held back becomes a candidate, its notes go to general. An unwanted one the person sets to done with the reason \"not a project\"; nothing is deleted.";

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
            "set it up without asking",
            "\"not a project\"",
            "action create",
            "becomes a candidate",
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
                where_: Vec::new(),
                created_by: None,
                session: None,
                end_reason: None,
                distinct_from: Vec::new(),
                history: Vec::new(),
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
            .take_while(|l| !l.starts_with("As arguments"))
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
