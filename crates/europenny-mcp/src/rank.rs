//! The one matcher and the one ranking of `search` and `recent_work`: no
//! model and no index.
//!
//! A question comes in one to four wordings, each a few words. A word
//! matches where it occurs in the folded text (umlauts both ways), so a word
//! inside a German compound and a part of an account number are found; a
//! whole word counts most, the start of one more than its middle.
//!
//! An item matches a wording in full when it holds every word, in its name,
//! in its text or in one message typed beside it; other messages of the same
//! chat do not count. What holds a part of the words, and not only common
//! ones, is `nearest` and never an answer. The score adds up, per word, how
//! rare it is and where it stands: name, then one message, then text (as in
//! BM25, damped by length). It is multiplied by the share of the words found.
//! The best wording decides, the others add a little.
//!
//! Words such as `repo` or `Ordner` ask for a kind of item and need not
//! occur; alone they are words like any other too. Words such as `the` or
//! `von` are left out. The ranking is deterministic.

use std::collections::BTreeSet;

use crate::text::fold;

/// Most wordings of one question.
pub(crate) const MAX_WORDINGS: usize = 4;
/// Weight of a word in the name, in one message beside and in the text.
const NAME: f64 = 3.0;
const BESIDE: f64 = 1.5;
const TEXT: f64 = 1.2;
/// How much more an item of the kind asked for counts.
const WANTED: f64 = 3.0;
/// What the other wordings add to the best.
const OTHERS: f64 = 0.3;
/// A nearest item scores at least this part of the first one.
const NEAR: f64 = 0.4;
/// And its words are, on average, at least this rare against those of the
/// whole question: one common word of two is no lead, one rare word of three
/// is.
const FAIR: f64 = 0.75;
/// How rare a word is, is told as among at least this many things.
const ITEMS: f64 = 50.0;
/// A word shorter than this, in characters, is found inside others by chance.
const SHORT: usize = 4;

/// Words that say nothing about what is looked for, folded.
const STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "at", "by", "for", "from", "with", "my",
    "our", "is", "are", "was", "i", "we", "that", "this", "what", "where", "which", "der", "die",
    "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "und", "oder", "im",
    "am", "an", "auf", "aus", "bei", "fuer", "mit", "von", "vom", "zu", "zum", "zur", "ist",
    "sind", "war", "ich", "wir", "mein", "meine", "unser", "unsere", "wo", "welche",
];

/// The kinds of items, as text and JSON name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    /// An index entry: read by a session, not checked.
    #[default]
    Index,
    Sheet,
    File,
    Repo,
    Folder,
    Page,
    Chat,
    Decision,
    /// A line of a session log: the session's words, not the person's.
    Log,
    Project,
    Payee,
    /// Known by its name on the disk only.
    OnDisk,
    /// Text from elsewhere, pasted into a chat: not the person's words.
    Pasted,
}

impl Kind {
    /// As a line of text begins.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Kind::Index => "index",
            Kind::Sheet => "sheet",
            Kind::File => "file",
            Kind::Repo => "repo",
            Kind::Folder => "folder",
            Kind::Page => "page",
            Kind::Chat => "chat",
            Kind::Decision => "decision",
            Kind::Log => "log",
            Kind::Project => "project",
            Kind::Payee => "payee",
            Kind::OnDisk => "on disk",
            Kind::Pasted => "pasted",
        }
    }
}

/// A kind of item a word of the question asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wants {
    Repo,
    Folder,
    Project,
}

impl Wants {
    fn of(word: &str) -> Option<Wants> {
        Some(match word {
            "repo" | "repos" | "repository" | "repositories" => Wants::Repo,
            "folder" | "folders" | "ordner" | "verzeichnis" | "directory" => Wants::Folder,
            "project" | "projects" | "projekt" | "projekte" => Wants::Project,
            _ => return None,
        })
    }

    fn takes(self, d: &Doc) -> bool {
        match d.kind {
            _ if d.folder => self != Wants::Repo,
            Kind::Repo | Kind::Project => true,
            Kind::Folder => self != Wants::Repo,
            _ => false,
        }
    }
}

/// One wording: which of the question's words it has, and the kind of item
/// it asks for.
#[derive(Debug, Clone)]
struct Wording {
    words: Vec<usize>,
    wants: Option<Wants>,
    /// Only a word for a kind: all of that kind, and what holds the word.
    bare: bool,
}

/// A question in its wordings.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    /// As given, for the head of the answer.
    pub given: Vec<String>,
    wordings: Vec<Wording>,
    /// Every word once, folded.
    pub words: Vec<String>,
}

impl Asked {
    /// The question from `query` and `queries`; `None` without a word.
    pub(crate) fn of(query: Option<&str>, queries: &[String]) -> Result<Option<Asked>, String> {
        let mut given: Vec<String> = query
            .into_iter()
            .chain(queries.iter().map(String::as_str))
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_string)
            .collect();
        let mut seen = std::collections::HashSet::new();
        given.retain(|q| seen.insert(q.clone()));
        if given.len() > MAX_WORDINGS {
            return Err(format!(
                "at most {MAX_WORDINGS} wordings, got {}",
                given.len()
            ));
        }
        let mut words: Vec<String> = Vec::new();
        let mut wordings = Vec::new();
        for q in &given {
            let mut all: Vec<String> = Vec::new();
            for w in q.split_whitespace() {
                let w = fold(w).replace('\\', "/");
                let bare = w.trim_matches(|c: char| !c.is_alphanumeric());
                if !bare.is_empty() && !all.iter().any(|x| x == bare) {
                    all.push(bare.to_string());
                }
            }
            let wants = all.iter().find_map(|w| Wants::of(w));
            // Without words of its own a question keeps what it has.
            let less = |all: &mut Vec<String>, out: &dyn Fn(&str) -> bool| {
                let some = all.iter().any(|w| !out(w));
                all.retain(|w| !some || !out(w));
                some
            };
            less(&mut all, &|w| STOP.contains(&w));
            let bare = !less(&mut all, &|w| Wants::of(w).is_some());
            let at = all.into_iter().map(|w| {
                words.iter().position(|x| *x == w).unwrap_or_else(|| {
                    words.push(w);
                    words.len() - 1
                })
            });
            let w = Wording {
                words: at.collect(),
                wants,
                bare,
            };
            if !w.words.is_empty() {
                wordings.push(w);
            }
        }
        Ok((!wordings.is_empty()).then_some(Asked {
            given,
            wordings,
            words,
        }))
    }

    /// The words at `at`, for the lines that show where they stand.
    pub(crate) fn words_at(&self, at: &[usize]) -> Vec<String> {
        at.iter()
            .filter_map(|i| self.words.get(*i).cloned())
            .collect()
    }
}

/// What is known of one item. Texts are folded.
#[derive(Debug, Clone, Default)]
pub(crate) struct Doc {
    pub kind: Kind,
    /// A paper that is a folder.
    pub folder: bool,
    /// Its name and title.
    pub name: String,
    pub text: String,
    /// The messages typed beside it, by number, each with how much it says
    /// about the item (0 to 1).
    pub beside: Vec<(usize, f64)>,
    /// Multiplies the score: less than 1 for what is not current, gone or
    /// only a name.
    pub factor: f64,
    /// The newer of two equal ones comes first.
    pub date: Option<String>,
}

/// One matching item.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Match {
    pub doc: usize,
    /// It holds every word of a wording.
    pub full: bool,
    /// The words found and those not, of the wording that fits best.
    pub found: Vec<usize>,
    pub missing: Vec<usize>,
    /// The message beside it that fits best.
    pub beside: Option<usize>,
    pub score: f64,
}

/// How well a word stands in a text.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Stand {
    /// The best occurrence: a whole word 1, the start of one 0.5, inside one
    /// 0.35, a short word inside one 0.1.
    pub best: f64,
    /// All of the first few added up, and the whole ones among them.
    sum: f64,
    wholes: f64,
}

impl Stand {
    fn whole(self) -> bool {
        self.best >= 1.0
    }

    /// Without what is only a part of a word.
    fn only_whole(self) -> Stand {
        Stand {
            best: if self.whole() { 1.0 } else { 0.0 },
            sum: self.wholes,
            wholes: self.wholes,
        }
    }
}

/// How `word` stands in `text`, both folded. A word ends at any other sign,
/// and where letters and digits meet.
pub(crate) fn stands(text: &str, word: &str) -> Stand {
    let joined = |a: Option<char>, b: Option<char>| {
        let both = |of: fn(char) -> bool| a.is_some_and(of) && b.is_some_and(of);
        both(char::is_alphabetic) || both(char::is_numeric)
    };
    let mut s = Stand::default();
    for (n, (i, _)) in text.match_indices(word).enumerate() {
        // Beyond the first few only a whole word is of interest.
        let few = n < 12;
        if !few && s.whole() {
            break;
        }
        let before = joined(text[..i].chars().next_back(), word.chars().next());
        let after = joined(
            word.chars().next_back(),
            text[i + word.len()..].chars().next(),
        );
        let q = match (before, after) {
            (false, false) => 1.0,
            (false, true) => 0.5,
            _ if !short(word) => 0.35,
            _ => 0.1,
        };
        s.best = s.best.max(q);
        if few || q >= 1.0 {
            s.sum += q;
        }
        if q >= 1.0 {
            s.wholes += q;
        }
    }
    s
}

/// Whether a word is found inside others by chance.
pub(crate) fn short(word: &str) -> bool {
    word.chars().count() < SHORT
}

/// `text` folded for matching; words that only a change of case parts
/// (`SkiUpgrade`, `HTMLPage`) follow once more, apart.
pub(crate) fn fold_name(text: &str) -> String {
    let mut out = fold(text);
    for w in text.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = w.chars().collect();
        let mut parts = String::new();
        for (i, c) in chars.iter().enumerate() {
            let before = i.checked_sub(1).and_then(|b| chars.get(b));
            let next = chars.get(i + 1);
            let starts = c.is_uppercase()
                && before.is_some_and(|b| {
                    b.is_lowercase() || (b.is_uppercase() && next.is_some_and(|n| n.is_lowercase()))
                });
            if starts {
                parts.push(' ');
            }
            parts.push(*c);
        }
        if parts.contains(' ') {
            out.push(' ');
            out.push_str(&fold(&parts));
        }
    }
    out
}

/// Where the words of the question stand in one item.
#[derive(Default, Clone)]
struct Seen {
    name: f64,
    text: f64,
    /// As a whole word in one of them.
    whole: bool,
}

/// The items of `docs` that hold words of the question: first those with
/// every word of a wording, then the nearest; in both the best first.
/// `messages` are the folded typed messages `Doc::beside` counts.
pub(crate) fn rank(asked: &Asked, docs: &[Doc], messages: &[&str]) -> Vec<Match> {
    let words = |texts: &mut dyn Iterator<Item = &str>| -> Vec<Vec<Stand>> {
        texts
            .map(|t| asked.words.iter().map(|w| stands(t, w)).collect())
            .collect()
    };
    let mut names = words(&mut docs.iter().map(|d| d.name.as_str()));
    let mut texts = words(&mut docs.iter().map(|d| d.text.as_str()));
    let mut typed = words(&mut messages.iter().copied());
    // Pasted text comes after everything else and does not say how rare a
    // word is there.
    let pasted = |d: &Doc| d.kind == Kind::Pasted;
    // A message counts once, however many files its turn touched.
    let own = |d: &&Doc| !pasted(d);
    let said: BTreeSet<usize> = docs
        .iter()
        .filter(own)
        .flat_map(|d| d.beside.iter().map(|(m, _)| *m))
        .collect();
    // A short word that stands alone somewhere is not looked for in others.
    for k in (0..asked.words.len()).filter(|k| short(&asked.words[*k])) {
        let alone = |of: &[Vec<Stand>], i: usize| of.get(i).is_some_and(|s| s[k].whole());
        let some = (0..docs.len())
            .filter(|i| !pasted(&docs[*i]))
            .any(|i| alone(&names, i) || alone(&texts, i))
            || said.iter().any(|m| alone(&typed, *m));
        if some {
            for s in names.iter_mut().chain(&mut texts).chain(&mut typed) {
                s[k] = s[k].only_whole();
            }
        }
    }
    // How the words stand in a message; a long one says less.
    let at = |w: usize, m: usize| {
        let long = messages.get(m).map_or(0, |m| m.len()) as f64 / 1500.0;
        typed.get(m).map_or(0.0, |s| s[w].best) / (1.0 + long)
    };
    let with_text = docs.iter().filter(|d| !d.text.is_empty()).count().max(1);
    let mean = docs.iter().map(|d| d.text.len()).sum::<usize>() as f64 / with_text as f64;
    let seen: Vec<Vec<Seen>> = docs
        .iter()
        .zip(names.iter().zip(&texts))
        .map(|(d, (name, text))| {
            let long = 0.25 + 0.75 * d.text.len() as f64 / mean.max(1.0);
            let one = |(name, text): (&Stand, &Stand)| Seen {
                name: name.best,
                // Many beginnings of other words do not make a whole one.
                text: text.best * text.sum / (text.sum + 1.2 * long),
                whole: name.whole() || text.whole(),
            };
            name.iter().zip(text).map(one).collect()
        })
        .collect();
    let n = (docs.iter().filter(own).count() + said.len()) as f64;
    let n = n.max(ITEMS);
    let rare: Vec<f64> = (0..asked.words.len())
        .map(|k| {
            let holds = |s: &Seen| s.name > 0.0 || s.text > 0.0;
            let docs = docs.iter().zip(&seen);
            let docs = docs.filter(|(d, s)| !pasted(d) && holds(&s[k])).count();
            let df = (docs + said.iter().filter(|m| at(k, **m) > 0.0).count()) as f64;
            (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
        })
        .collect();
    // A short word counts for the nearest only when it stands alone.
    let alone = |w: usize, m: Option<usize>| {
        let at = m.and_then(|m| typed.get(m));
        !short(&asked.words[w]) || at.is_some_and(|s| s[w].whole())
    };
    let mut out: Vec<Match> = Vec::new();
    for (i, (d, s)) in docs.iter().zip(&seen).enumerate() {
        let mut best: Option<Match> = None;
        let mut sum = 0.0;
        for w in &asked.wordings {
            let Some(m) = fits(w, d, s, &rare, at, alone).map(|m| Match { doc: i, ..m }) else {
                continue;
            };
            sum += m.score;
            if best
                .as_ref()
                .is_none_or(|b| (m.full, m.score) > (b.full, b.score))
            {
                best = Some(m);
            }
        }
        if let Some(mut b) = best {
            b.score += OTHERS * (sum - b.score);
            out.push(b);
        }
    }
    out.sort_by(|a, b| {
        let (x, y) = (&docs[a.doc], &docs[b.doc]);
        b.full
            .cmp(&a.full)
            .then_with(|| pasted(x).cmp(&pasted(y)))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| y.date.cmp(&x.date))
            .then_with(|| x.name.cmp(&y.name))
            .then_with(|| a.doc.cmp(&b.doc))
    });
    let near = out.iter().find(|m| !m.full).map_or(0.0, |m| m.score * NEAR);
    out.retain(|m| m.full || m.score >= near);
    out
}

/// One item against one wording: `at` is how well a word stands in a
/// message, `alone` whether a match there is more than chance.
fn fits(
    w: &Wording,
    d: &Doc,
    seen: &[Seen],
    rare: &[f64],
    at: impl Fn(usize, usize) -> f64,
    alone: impl Fn(usize, Option<usize>) -> bool,
) -> Option<Match> {
    let wanted = w.wants.is_some_and(|x| x.takes(d));
    let factor = d.factor * if wanted { WANTED } else { 1.0 };
    // `repos` alone asks for all of them.
    if w.bare && wanted {
        return Some(Match {
            doc: 0,
            full: true,
            found: Vec::new(),
            missing: Vec::new(),
            beside: None,
            score: NAME * factor,
        });
    }
    // A folder says nothing about the words typed in it.
    let counts = d.kind != Kind::Folder || wanted;
    let beside = d.beside.iter().filter(|_| counts).map(|(m, how)| {
        let hold: f64 = w.words.iter().map(|k| rare[*k] * at(*k, *m)).sum();
        (hold * how, *m, *how)
    });
    let beside = beside
        .filter(|x| x.0 > 0.0)
        .max_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let message = beside.map(|x| x.1);
    let typed = |k: usize| beside.map_or(0.0, |(_, m, how)| how * at(k, m));
    // The folder of a file that is only a name completes the name.
    if d.kind == Kind::OnDisk && !w.words.iter().any(|k| seen[*k].name > 0.0) {
        return None;
    }
    let holds = |k: &usize| seen[*k].name > 0.0 || seen[*k].text > 0.0 || typed(*k) > 0.0;
    let full = w.words.iter().all(holds);
    let near = |k: &usize| holds(k) && (full || seen[*k].whole || alone(*k, message));
    let (found, missing): (Vec<usize>, Vec<usize>) = w.words.iter().partition(|k| near(k));
    let (mut score, mut share, mut clear) = (0.0, 0.0, false);
    for k in &found {
        let (s, typed) = (&seen[*k], typed(*k));
        clear |= s.name >= 0.35 || s.text >= 0.05 || typed >= 0.2;
        share += rare[*k];
        score += rare[*k] * (NAME * s.name + TEXT * s.text + BESIDE * typed);
    }
    let whole: f64 = w.words.iter().map(|k| rare[*k]).sum();
    let fair = FAIR * whole * found.len() as f64 / w.words.len() as f64;
    // The kind asked for is a part of the question too.
    let common = !wanted && share < fair;
    // Too little of the question, or only inside other words, says nothing.
    if found.is_empty() || (!full && (!clear || common)) {
        return None;
    }
    Some(Match {
        doc: 0,
        full,
        found,
        missing,
        beside: message,
        score: score / whole * share / whole * factor,
    })
}

/// A score as shown: three decimals.
pub(crate) fn shown_score(s: f64) -> f64 {
    (s * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(q: &[&str]) -> Asked {
        let q: Vec<String> = q.iter().map(|s| s.to_string()).collect();
        Asked::of(None, &q).unwrap().unwrap()
    }

    fn doc(kind: Kind, name: &str, text: &str) -> Doc {
        Doc {
            kind,
            name: fold(name),
            text: fold(text),
            factor: 1.0,
            ..Doc::default()
        }
    }

    fn order(q: &[&str], docs: &[Doc], typed: &[&str]) -> Vec<(usize, bool)> {
        rank(&asked(q), docs, typed)
            .iter()
            .map(|m| (m.doc, m.full))
            .collect()
    }

    #[test]
    fn wordings_are_read_and_counted() {
        let a = Asked::of(Some("Wo ist die Größe?"), &["the SIZE, size".into()])
            .unwrap()
            .unwrap();
        assert_eq!(a.words, ["groesse", "size"]);
        assert_eq!(a.words_at(&[0, 9]), ["groesse"]);
        assert_eq!(asked(&["Wo ist das"]).words, ["wo", "ist", "das"]);
        assert!(Asked::of(Some("  "), &[]).unwrap().is_none());
        assert!(Asked::of(Some("-"), &[]).unwrap().is_none());
        let five: Vec<String> = (0..5).map(|i| format!("x{i}")).collect();
        assert!(Asked::of(None, &five).unwrap_err().contains("at most 4"));
    }

    #[test]
    fn a_whole_word_counts_more_than_a_part_of_one() {
        let best = |text: &str, word: &str| stands(&fold_name(text), word).best;
        assert_eq!(best("die rate", "rate"), 1.0);
        assert_eq!(best("ratenzahlung", "rate"), 0.5);
        assert_eq!(best("separate", "rate"), 0.35);
        assert_eq!(best("scvs", "cv"), 0.1);
        assert_eq!(stands("rate rate", "rate").sum, 2.0);
        assert_eq!(stands("nichts", "rate"), Stand::default());
        // A word ends at a sign, a digit and a change of case.
        for name in [
            "my_ski_plan.md",
            "ski-2",
            "Ski2026",
            "2026ski",
            "MySkiPlan",
            "SKIPlan",
        ] {
            assert_eq!(best(name, "ski"), 1.0, "{name}");
        }
        assert_eq!(best("SkiPlan", "skiplan"), 1.0);
        assert_eq!(best("modell430d", "430"), 1.0);
        assert_eq!(best("12025", "2025"), 0.35);
        // Behind many beginnings the whole word is still seen.
        let skills = "skills ".repeat(30) + "ski";
        assert_eq!(stands(&skills, "ski").best, 1.0);
    }

    /// A whole word in a name comes before beginnings everywhere; a short
    /// word is not looked for in others once it stands alone somewhere.
    #[test]
    fn a_beginning_is_no_whole_word() {
        let typed = ["update the skill, the skin and the skills"];
        let beside = |name: &str| Doc {
            beside: vec![(0, 1.0)],
            ..doc(Kind::File, name, "skills, skin, skipping skills")
        };
        let mut docs: Vec<Doc> = (0..30).map(|i| beside(&format!("SKILL-{i}.md"))).collect();
        assert_eq!(order(&["ski"], &docs, &typed).len(), 30);
        docs.push(doc(
            Kind::File,
            "holiday_ski_rental.md",
            "holiday_ski_rental.md",
        ));
        assert_eq!(order(&["ski"], &docs, &typed), [(30, true)]);
        // A longer one is, after the whole.
        let docs = [
            Doc {
                beside: vec![(0, 1.0)],
                ..doc(Kind::File, "Rates.md", "rates and rates and rates")
            },
            doc(Kind::File, "my_rate_plan.md", "x"),
        ];
        let found = order(&["rate"], &docs, &["the rates"]);
        assert_eq!(found, [(1, true), (0, true)]);
    }

    /// All words first; a part of them is named as such, by any wording.
    #[test]
    fn full_matches_come_first_and_the_nearest_after() {
        let docs = [
            doc(Kind::Index, "Mietvertrag", "Kaution und Miete"),
            doc(Kind::Index, "Mietspiegel", "die Stadt"),
            doc(Kind::Index, "Kaution Kaution", "nur das"),
        ];
        assert_eq!(
            order(&["mietvertrag kaution"], &docs, &[]),
            [(0, true), (2, false)]
        );
        let m = &rank(&asked(&["lease deposit", "Kaution Depot"]), &docs, &[])[0];
        assert_eq!((m.doc, m.full), (2, false));
        assert_eq!(
            (m.found.as_slice(), m.missing.as_slice()),
            (&[2][..], &[3][..])
        );
        assert_eq!(order(&["lease", "Mietvertrag"], &docs, &[]), [(0, true)]);
        // A short word inside another is no lead.
        assert!(order(&["tie boat"], &docs, &[]).is_empty());
        assert!(order(&["nothing"], &docs, &[]).is_empty());
    }

    /// One message beside an item answers; words spread over a chat do not.
    #[test]
    fn a_long_chat_does_not_bring_up_all_it_worked_on() {
        let typed = ["look at my cv", "the shell is slow", "a heating calculator"];
        let beside = |m: usize, name: &str| Doc {
            beside: vec![(m, 1.0)],
            ..doc(Kind::File, name, "")
        };
        let docs = [
            beside(1, "profile.toml"),
            beside(0, "lebenslauf.md"),
            beside(1, "calculator.html"),
        ];
        assert_eq!(order(&["cv"], &docs, &typed), [(1, true)]);
        assert_eq!(
            order(&["shell slow cv"], &docs, &typed),
            [(2, false), (0, false)]
        );
        // Words typed at another turn do not complete a name.
        assert_eq!(order(&["heating calculator"], &docs, &typed), [(2, false)]);
        assert!(
            order(&["heating shell calculator"], &docs, &typed)
                .iter()
                .all(|m| !m.1)
        );
    }

    /// One common word of two is no lead; a short word counts only when it
    /// stands alone.
    #[test]
    fn the_nearest_hold_a_fair_share_of_the_question() {
        let mut docs: Vec<Doc> = (2020..2026)
            .map(|y| doc(Kind::Index, &format!("Tax {y}"), "income tax"))
            .collect();
        assert!(order(&["dog tax"], &docs, &[]).is_empty());
        docs.extend((0..8).map(|i| doc(Kind::File, &format!("other-{i}.md"), "")));
        docs.push(doc(Kind::Index, "Car return", "at the end"));
        assert_eq!(order(&["car handover"], &docs, &[]), [(14, false)]);
        docs[14].name = "carton return".into();
        assert!(order(&["car handover"], &docs, &[]).is_empty());
        // In a message as in a name.
        docs[14].beside = vec![(0, 1.0)];
        assert!(order(&["car handover"], &docs, &["the scarf"]).is_empty());
        assert_eq!(order(&["car handover"], &docs, &["the car"]), [(14, false)]);
        // It still completes a whole.
        assert_eq!(order(&["car return"], &docs, &[]), [(14, true)]);
    }

    #[test]
    fn a_word_for_a_kind_prefers_it_and_need_not_occur() {
        let docs = [
            doc(Kind::File, "garden.md", ""),
            doc(Kind::Repo, "garden-planner", ""),
            doc(Kind::Folder, "garden", ""),
            doc(Kind::Repo, "chess", ""),
        ];
        assert_eq!(order(&["garden repo"], &docs, &[])[0], (1, true));
        assert_eq!(order(&["Ordner garden"], &docs, &[])[0], (2, true));
        assert_eq!(order(&["repos"], &docs, &[]).len(), 2);
        // The kind and a part of the words, though the word is common.
        let many: Vec<Doc> = (0..30).map(|_| doc(Kind::File, "garden.md", "")).collect();
        let docs: Vec<Doc> = docs.into_iter().chain(many).collect();
        assert_eq!(order(&["garden shed repo"], &docs, &[]), [(1, false)]);
        // Alone it is a word like any other too, after what is of the kind.
        let docs = [
            doc(Kind::Index, "Projektplan", "what comes when"),
            doc(Kind::Repo, "chess", ""),
            doc(Kind::Index, "Lease", ""),
        ];
        assert_eq!(order(&["Projekt"], &docs, &[]), [(1, true), (0, true)]);
    }

    #[test]
    fn what_is_not_current_comes_later_and_ties_go_to_the_newer() {
        let mut docs = [
            doc(Kind::Sheet, "fee", ""),
            doc(Kind::Sheet, "fee", ""),
            doc(Kind::Sheet, "fee", ""),
        ];
        docs[0].factor = 0.4;
        docs[2].date = Some("2026-05-01".into());
        let ids: Vec<usize> = order(&["fee"], &docs, &[]).iter().map(|m| m.0).collect();
        assert_eq!(ids, [2, 1, 0]);
        assert_eq!(shown_score(1.23456), 1.235);
    }
}
