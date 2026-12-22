//! The one matcher and the one ranking of `search` and `recent_work`: no
//! model and no index.
//!
//! A question comes in one to four wordings, each a few words. A word
//! matches where it occurs in the folded text (umlauts both ways), so a word
//! inside a German compound and a part of an account number are found; a
//! whole word counts most, the start of one more than its middle.
//!
//! An item matches a wording in full when it holds every word, in its name,
//! in its text or in one message typed beside it. What holds a part of the
//! words is `nearest` and never an answer. The score adds up, per word, how
//! rare it is and where it stands: name, then one message, then text (as in
//! BM25, damped by length), then hardly anything for the other messages of
//! the chats that made it. It is multiplied by the share of the words found.
//! The best wording decides, the others add a little.
//!
//! Words such as `repo` or `Ordner` ask for a kind of item and need not
//! occur. The ranking is deterministic.

use crate::text::fold;

/// Most wordings of one question.
pub(crate) const MAX_WORDINGS: usize = 4;
/// Weight of a word in the name, in one message beside, in the text, and in
/// other messages of the chats.
const NAME: f64 = 3.0;
const BESIDE: f64 = 1.5;
const TEXT: f64 = 1.2;
const WEAK: f64 = 0.2;
/// How much more an item of the kind asked for counts.
const WANTED: f64 = 3.0;
/// What the other wordings add to the best.
const OTHERS: f64 = 0.3;
/// A nearest item scores at least this part of the first one.
const NEAR: f64 = 0.4;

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
            all.retain(|w| Wants::of(w).is_none());
            let at = all.into_iter().map(|w| {
                words.iter().position(|x| *x == w).unwrap_or_else(|| {
                    words.push(w);
                    words.len() - 1
                })
            });
            let w = Wording {
                words: at.collect(),
                wants,
            };
            if !w.words.is_empty() || w.wants.is_some() {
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
    /// The chats that made it, by number: their other messages.
    pub weak: Vec<usize>,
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

/// How well `word` stands in `text`: the best occurrence (a whole word 1,
/// the start of one 0.8, inside one 0.5, a short word inside one 0.1) and
/// their sum over the first few.
fn stands(text: &str, word: &str) -> (f64, f64) {
    let (mut best, mut sum) = (0.0f64, 0.0);
    for (i, _) in text.match_indices(word).take(12) {
        let before = text[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
        let after = text[i + word.len()..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric);
        let q = match (before, after) {
            (false, false) => 1.0,
            (false, true) => 0.8,
            _ if word.len() >= 4 => 0.5,
            _ => 0.1,
        };
        best = best.max(q);
        sum += q;
    }
    (best, sum)
}

/// Where the words of the question stand in one item.
#[derive(Default, Clone)]
struct Seen {
    name: f64,
    text: f64,
    weak: f64,
}

/// The items of `docs` that hold words of the question: first those with
/// every word of a wording, then the nearest; in both the best first.
/// `messages` are the folded typed messages `Doc::beside` counts, `chat_of`
/// the chat of each.
pub(crate) fn rank(
    asked: &Asked,
    docs: &[Doc],
    messages: &[&str],
    chat_of: &[usize],
) -> Vec<Match> {
    // How the words stand in every message; a long one says less.
    let typed: Vec<Vec<f64>> = asked
        .words
        .iter()
        .map(|w| {
            messages
                .iter()
                .map(|m| stands(m, w).0 / (1.0 + m.len() as f64 / 1500.0))
                .collect()
        })
        .collect();
    let at = |w: usize, m: usize| typed[w].get(m).copied().unwrap_or(0.0);
    // The best message of each chat.
    let chats = chat_of.iter().max().map_or(0, |m| m + 1);
    let mut in_chat = vec![vec![0.0f64; chats]; asked.words.len()];
    for (best, typed) in in_chat.iter_mut().zip(&typed) {
        for (c, q) in chat_of.iter().zip(typed) {
            best[*c] = best[*c].max(*q);
        }
    }
    let texts = docs.iter().filter(|d| !d.text.is_empty()).count().max(1);
    let mean = docs.iter().map(|d| d.text.len()).sum::<usize>() as f64 / texts as f64;
    let seen: Vec<Vec<Seen>> = docs
        .iter()
        .map(|d| {
            let long = 0.25 + 0.75 * d.text.len() as f64 / mean.max(1.0);
            let one = |(k, w): (usize, &String)| {
                let sum = stands(&d.text, w).1;
                Seen {
                    name: stands(&d.name, w).0,
                    text: sum / (sum + 1.2 * long),
                    weak: d.weak.iter().map(|c| in_chat[k][*c]).fold(0.0, f64::max),
                }
            };
            asked.words.iter().enumerate().map(one).collect()
        })
        .collect();
    // Pasted text comes after everything else and does not say how rare a
    // word is there.
    let pasted = |d: &Doc| d.kind == Kind::Pasted;
    let n = docs.iter().filter(|d| !pasted(d)).count() as f64;
    let rare: Vec<f64> = (0..asked.words.len())
        .map(|k| {
            let df = docs.iter().zip(&seen).filter(|(d, s)| {
                let typed = || d.beside.iter().any(|(m, _)| at(k, *m) > 0.0);
                !pasted(d) && (s[k].name > 0.0 || s[k].text > 0.0 || typed())
            });
            let df = df.count() as f64;
            (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
        })
        .collect();
    let mut out: Vec<Match> = Vec::new();
    for (i, (d, s)) in docs.iter().zip(&seen).enumerate() {
        let mut best: Option<Match> = None;
        let mut sum = 0.0;
        for w in &asked.wordings {
            let Some(m) = fits(w, d, s, &rare, at).map(|m| Match { doc: i, ..m }) else {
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

/// One item against one wording.
fn fits(
    w: &Wording,
    d: &Doc,
    seen: &[Seen],
    rare: &[f64],
    at: impl Fn(usize, usize) -> f64,
) -> Option<Match> {
    let wanted = w.wants.is_some_and(|x| x.takes(d));
    let factor = d.factor * if wanted { WANTED } else { 1.0 };
    // `repos` alone asks for all of them.
    if w.words.is_empty() {
        return wanted.then(|| Match {
            doc: 0,
            full: true,
            found: Vec::new(),
            missing: Vec::new(),
            beside: None,
            score: factor,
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
    let (mut score, mut whole, mut share) = (0.0, 0.0, 0.0);
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    let (mut clear, mut later) = (false, false);
    let named = w.words.iter().any(|k| seen[*k].name > 0.0);
    // The folder of a file that is only a name completes the name.
    if d.kind == Kind::OnDisk && !named {
        return None;
    }
    for k in &w.words {
        let s = &seen[*k];
        let typed = beside.map_or(0.0, |(_, m, how)| how * at(*k, m));
        let strong = s.name > 0.0 || s.text > 0.0 || typed > 0.0;
        whole += rare[*k];
        // Words typed elsewhere in the chat only complete a name.
        if !strong && !(named && s.weak > 0.0) {
            missing.push(*k);
            continue;
        }
        found.push(*k);
        later |= !strong;
        clear |= s.name >= 0.5 || s.text >= 0.1 || typed >= 0.3;
        share += rare[*k] * if strong { 1.0 } else { 0.5 };
        score += rare[*k]
            * (NAME * s.name
                + TEXT * s.text
                + BESIDE * typed
                + if strong { 0.0 } else { WEAK * s.weak });
    }
    let full = missing.is_empty() && !found.is_empty();
    // A part of the words, and only inside others, says nothing.
    if found.is_empty() || (!full && !clear) || (later && !named) {
        return None;
    }
    Some(Match {
        doc: 0,
        full,
        found,
        missing,
        beside: beside.map(|x| x.1),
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
        rank(&asked(q), docs, typed, &vec![0; typed.len()])
            .iter()
            .map(|m| (m.doc, m.full))
            .collect()
    }

    #[test]
    fn wordings_are_read_and_counted() {
        let a = Asked::of(Some("Wo ist die Größe?"), &["the SIZE, size".into()])
            .unwrap()
            .unwrap();
        assert_eq!(a.words, ["wo", "ist", "die", "groesse", "the", "size"]);
        assert_eq!(a.words_at(&[3, 9]), ["groesse"]);
        assert!(Asked::of(Some("  "), &[]).unwrap().is_none());
        assert!(Asked::of(Some("-"), &[]).unwrap().is_none());
        let five: Vec<String> = (0..5).map(|i| format!("x{i}")).collect();
        assert!(Asked::of(None, &five).unwrap_err().contains("at most 4"));
    }

    #[test]
    fn a_whole_word_counts_more_than_a_part_of_one() {
        assert_eq!(stands("die rate", "rate").0, 1.0);
        assert_eq!(stands("ratenzahlung", "rate").0, 0.8);
        assert_eq!(stands("separate", "rate").0, 0.5);
        assert_eq!(stands("scvs", "cv").0, 0.1);
        assert_eq!(stands("rate rate", "rate").1, 2.0);
        assert_eq!(stands("nichts", "rate"), (0.0, 0.0));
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
        let m = &rank(&asked(&["lease deposit", "Kaution Depot"]), &docs, &[], &[])[0];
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
            weak: vec![0],
            ..doc(Kind::File, name, "")
        };
        let docs = [
            beside(1, "profile.toml"),
            beside(0, "lebenslauf.md"),
            beside(1, "calculator.html"),
        ];
        assert_eq!(order(&["cv"], &docs, &typed), [(1, true)]);
        assert_eq!(order(&["shell slow cv"], &docs, &typed).len(), 3);
        // A name and the words typed earlier make a whole.
        assert_eq!(order(&["heating calculator"], &docs, &typed), [(2, true)]);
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
