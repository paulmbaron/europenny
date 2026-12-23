//! Everything a search can find, each thing once, for the one ranking of
//! [`crate::rank`]: papers (sheets and index entries), payees, decisions,
//! log lines of the session notes, projects, chats, and the files, repositories, folders and pages the chats
//! worked on. Built in memory from what is there at each call; nothing is
//! stored.
//!
//! What names the same path is one item: a paper the chats worked on carries
//! those chats, a sheet stands for its originals, a project for the folders
//! of its `where`. In a repository the repository stands for the source
//! files; its documents and pictures are items of their own.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use europenny_bank::Transaction;
use europenny_sessions::{
    ChatMessage, ChatWork, Disk, FileKind, LogLine, Origins, Project, Reach, Record, RecordState,
    Skip, Trace, key_of, kind_of, normal_path, parent, traces,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::context::{Facts, ServerRun};
use crate::index::IndexView;
use crate::rank::{Asked, Doc, Kind, Match, fold_name, rank, short, shown_score, stands};
use crate::search::{
    CheckedValues, Hit, around, decision_hit, entry_hit, entry_text, log_hit, payee_hit, sheet_hit,
};
use crate::text::{fold, one_line};

/// How much more is looked at than is shown: what is not current or gone
/// makes room.
const LOOKED_AT: usize = 3;
/// Most items named as nearest, and only when fewer hold every word.
pub(crate) const NEAREST: usize = 5;
/// Files named below a repository or folder, and how many are looked for on
/// the disk to find that many.
const FILES: usize = 3;
const FILES_ASKED: usize = 40;
/// How much less counts what is not current, what is gone, what lies in a
/// temporary folder or a session's own.
const NOT_CURRENT: f64 = 0.4;
const GONE: f64 = 0.5;
const NOISE: f64 = 0.02;
/// A log line says what a session did, and there are many: what the person
/// decided comes before it where both hold the words.
const LOG: f64 = 0.5;
/// And what is known by its name only, not read.
const NAME_ONLY: f64 = 0.5;

/// What is searched. What a tool does not cover is empty.
pub(crate) struct Sources<'a> {
    pub data: &'a Path,
    pub run: &'a ServerRun,
    pub facts: Option<&'a Facts>,
    pub index: Option<&'a IndexView>,
    pub txns: &'a [Transaction],
    pub records: &'a [Record],
    /// What the session notes say was done and is open.
    pub logs: &'a [LogLine],
    pub projects: &'a [Project],
    /// What is known of the chats, and their messages.
    pub work: Option<&'a ChatWork>,
    pub turns: Vec<&'a ChatMessage>,
    pub skip: Skip,
    /// Files of the index roots that no entry of their own describes.
    pub names: &'a [String],
    /// The time for listing the folders the chats worked in.
    pub list_time: Duration,
}

impl<'a> Sources<'a> {
    /// Nothing yet, from the data folder.
    pub(crate) fn new(data: &'a Path, run: &'a ServerRun) -> Sources<'a> {
        Sources {
            data,
            run,
            facts: None,
            index: None,
            txns: &[],
            records: &[],
            logs: &[],
            projects: &[],
            work: None,
            turns: Vec::new(),
            skip: Skip::default(),
            names: &[],
            list_time: crate::on_disk::TIME,
        }
    }
}

/// One line of the answer.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Shown {
    pub kind: Kind,
    pub score: f64,
    /// For the nearest: the words it holds and those it does not.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// The fields of its kind.
    #[serde(flatten)]
    pub item: Value,
    #[serde(skip)]
    pub line: String,
    #[serde(skip)]
    pub more: Vec<String>,
    /// A sheet, an index entry or a payee.
    #[serde(skip)]
    pub paper: Option<Hit>,
}

/// What a question found.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Answered {
    /// Items that hold every word of a wording.
    pub total: usize,
    pub hits: Vec<Shown>,
    /// Those that hold some: no answer.
    pub nearest: Vec<Shown>,
    /// Folders the chats worked in whose names were not all listed.
    pub not_listed: usize,
    /// Folders behind a link or on a drive that is not there, while no file
    /// was found; else empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_looked_in: Vec<String>,
}

impl Answered {
    /// The line on `not_looked_in`, with its line break; empty without any.
    pub(crate) fn elsewhere(&self) -> String {
        let n = self.not_looked_in.len();
        if n == 0 {
            return String::new();
        }
        let mut names = self.not_looked_in[..n.min(3)].join(", ");
        if n > 3 {
            names.push_str(&format!(" and {} more", n - 3));
        }
        format!(
            "not looked in, as it is behind a link or its drive is not there (ask the person for the real path): {}\n",
            europenny_facts::one_line(&names)
        )
    }

    /// `N hits for "a", "b"`, and how many of them are shown.
    pub(crate) fn head(&self, asked: &Asked) -> String {
        let given: Vec<String> = asked.given.iter().map(|q| format!("{q:?}")).collect();
        let hits = if self.total == 1 { "hit" } else { "hits" };
        let mut s = format!("{} {hits} for {}", self.total, given.join(", "));
        if self.total > self.hits.len() {
            s.push_str(&format!(", showing {}", self.hits.len()));
        }
        s
    }

    /// The lines, best first, then the nearest under their own heading.
    pub(crate) fn render(&self) -> String {
        let mut s = String::new();
        let mut put = |h: &Shown, note: String| {
            s.push_str(&format!("{}{note}\n", h.line));
            for m in &h.more {
                s.push_str(&format!("  {m}\n"));
            }
        };
        for h in &self.hits {
            put(h, String::new());
        }
        if !self.nearest.is_empty() {
            put(
                &Shown {
                    line: "nearest, holding only some of the words:".into(),
                    ..Shown::empty()
                },
                String::new(),
            );
        }
        for h in &self.nearest {
            let note = format!(
                " (holds: {}; not: {})",
                h.holds.join(", "),
                h.missing.join(", ")
            );
            put(h, note);
        }
        let any = |of: fn(Kind) -> bool| {
            let mut all = self.hits.iter().chain(&self.nearest);
            all.any(|h| of(h.kind))
        };
        if any(|k| matches!(k, Kind::Chat | Kind::Decision)) {
            s.push_str("not checked facts: the lines from chats and decisions\n");
        }
        if any(|k| k == Kind::Log) {
            s.push_str("log lines are a session's words of that day, not the person's: no decision, and what was open may be done\n");
        }
        s
    }
}

impl Shown {
    /// No sheet, entry or file: it does not answer where a file is.
    pub(crate) fn no_file(&self) -> bool {
        use Kind::{Chat, Decision, Log, Page, Pasted, Payee};
        matches!(self.kind, Chat | Decision | Log | Page | Pasted | Payee)
    }

    /// Shows a fact stored as `unknown`.
    pub(crate) fn unknown(&self) -> bool {
        self.paper.as_ref().is_some_and(|h| h.unknown)
    }

    fn empty() -> Shown {
        Shown {
            kind: Kind::default(),
            score: 0.0,
            holds: Vec::new(),
            missing: Vec::new(),
            item: Value::Null,
            line: String::new(),
            more: Vec::new(),
            paper: None,
        }
    }
}

/// Where the rest of an item is.
#[derive(Clone, Default)]
enum Of<'a> {
    #[default]
    Path,
    Sheet(usize),
    Entry(usize),
    Payee(&'a str),
    Decision(usize),
    Log(usize),
    Project(usize),
    Chat,
    /// Its pasted blocks: number among the typed texts, turn, block.
    Pasted(Vec<(usize, usize, usize)>),
}

#[derive(Default)]
struct Item<'a> {
    of: Of<'a>,
    doc: Doc,
    /// The path or link.
    path: String,
    title: Option<String>,
    /// The turns that touched it, by number, and how.
    turns: Vec<(usize, Reach)>,
    /// The files in a repository or folder, by their number in the traces.
    files: Vec<usize>,
    worktree: bool,
    noise: bool,
}

/// The items while they are gathered.
struct Items<'a> {
    all: Vec<Item<'a>>,
    /// By path or link.
    at: HashMap<String, usize>,
}

impl<'a> Items<'a> {
    fn add(&mut self, item: Item<'a>, paths: impl IntoIterator<Item = String>) -> usize {
        let i = self.all.len();
        self.all.push(item);
        for p in paths {
            if let Some(p) = normal_path(&p, "") {
                self.at.entry(key_of(&p)).or_insert(i);
            }
        }
        i
    }

    /// The number of the item at `path`, made when there is none.
    fn at(&mut self, path: &str, key: &str, kind: Kind) -> usize {
        match self.at.get(key) {
            Some(i) => *i,
            None => {
                let name = path.rsplit('/').next().unwrap_or(path);
                let item = Item {
                    doc: doc(kind, name, path),
                    path: path.to_string(),
                    ..Item::default()
                };
                self.at.insert(key.to_string(), self.all.len());
                self.all.push(item);
                self.all.len() - 1
            }
        }
    }
}

fn doc(kind: Kind, name: &str, text: &str) -> Doc {
    Doc {
        kind,
        name: fold_name(name),
        text: fold_name(text),
        factor: 1.0,
        ..Doc::default()
    }
}

/// How much a message says about what its turn touched.
fn weight(how: Reach) -> f64 {
    match how {
        Reach::Given | Reach::Written => 1.0,
        Reach::NamedInCommand => 0.9,
        Reach::Read => 0.7,
        Reach::WorkedIn => 0.5,
    }
}

fn day(t: Option<&str>) -> Option<String> {
    t.and_then(|t| t.get(..10)).map(str::to_string)
}

fn when(m: &ChatMessage) -> Option<&str> {
    m.until.as_deref().or(m.time.as_deref())
}

/// The papers, payees, decisions and projects.
fn recorded<'a>(
    src: &Sources<'a>,
    data: &Path,
    typed: &mut Vec<String>,
    first: usize,
    checked: Option<&mut CheckedValues<'_>>,
) -> Items<'a> {
    let whole = |p: &str| data.join(p).to_string_lossy().replace('\\', "/");
    let mut items = Items {
        all: Vec::new(),
        at: HashMap::new(),
    };
    let sheets = src.facts.map_or(&[][..], |f| f.sheets());
    let texts = src.facts.map_or(&[][..], |f| f.texts());
    for (i, (s, text)) in sheets.iter().zip(texts).enumerate() {
        let name = format!("{} {} {} {}", s.title, s.subject, s.counterparty, s.id);
        let item = Item {
            of: Of::Sheet(i),
            doc: Doc {
                text: text.clone(),
                date: s.doc_date.map(|d| d.to_string()),
                ..doc(Kind::Sheet, &name, "")
            },
            ..Item::default()
        };
        let own = std::iter::once(whole(&s.path));
        items.add(item, own.chain(s.originals.iter().map(|o| whole(&o.file))));
    }
    let entries = src.index.zip(checked);
    for (i, e, text) in entries.into_iter().flat_map(|(v, c)| {
        let all = v.index.entries().iter().enumerate();
        all.map(|(i, e)| (i, e, entry_text(e, c)))
    }) {
        let item = Item {
            of: Of::Entry(i),
            doc: Doc {
                folder: e.is_folder(),
                date: e.doc_date.map(|d| d.to_string()),
                text,
                ..doc(Kind::Index, &format!("{} {}", e.title, e.path), "")
            },
            ..Item::default()
        };
        items.add(item, [whole(&e.path)]);
    }
    let mut payees: BTreeMap<&str, Vec<&Transaction>> = BTreeMap::new();
    for t in src.txns {
        payees.entry(t.payee.as_str()).or_default().push(t);
    }
    for (payee, list) in payees {
        let mut d = doc(Kind::Payee, payee, "");
        // The papers say more than who was paid.
        d.factor = 0.7;
        // One booking has to hold what the name does not.
        for t in &list {
            let parts = [&t.purpose, &t.category, &t.subcategory];
            let text: Vec<&str> = parts.into_iter().filter_map(|x| x.as_deref()).collect();
            if !text.is_empty() {
                d.beside.push((first + typed.len(), 1.0));
                typed.push(fold(&text.join(" ")));
            }
        }
        d.date = list.iter().map(|t| t.booking_date.to_string()).max();
        items.add(
            Item {
                of: Of::Payee(payee),
                doc: d,
                ..Item::default()
            },
            [],
        );
    }
    for (i, r) in src.records.iter().enumerate() {
        if !matches!(r.state, RecordState::Current | RecordState::Proposed) {
            continue;
        }
        let name = format!("{} {}", r.topic, r.area);
        let item = Item {
            of: Of::Decision(i),
            doc: Doc {
                date: day(Some(r.stated.as_deref().unwrap_or(&r.recorded))),
                ..doc(Kind::Decision, &name, &format!("{} {}", r.text, r.quote))
            },
            ..Item::default()
        };
        items.add(item, []);
    }
    for (i, l) in src.logs.iter().enumerate() {
        // The area is text, not name: it is on every line of a project.
        let text = format!("{} {} {}", l.done, l.open.as_deref().unwrap_or(""), l.area);
        let item = Item {
            of: Of::Log(i),
            doc: Doc {
                factor: LOG,
                date: day(Some(&l.at)),
                ..doc(Kind::Log, l.strand.as_deref().unwrap_or(""), &text)
            },
            ..Item::default()
        };
        items.add(item, []);
    }
    for (i, p) in src.projects.iter().enumerate() {
        let mut d = doc(
            Kind::Project,
            &format!("{} {}", p.slug, p.title),
            &format!("{} {}", p.goal, p.where_.join(" ")),
        );
        if p.state.as_str() != "active" {
            d.factor = 0.6;
        }
        let item = Item {
            of: Of::Project(i),
            doc: d,
            ..Item::default()
        };
        items.add(item, p.where_.iter().map(|w| whole(w)));
    }
    items
}

/// The folder of a file, a folder itself.
fn folder_of(t: &Trace) -> &str {
    let above = if t.file { parent(&t.path) } else { None };
    above.unwrap_or(&t.path)
}

/// What the chats touched.
fn worked_on(items: &mut Items<'_>, traces: &[Trace], skip: &Skip, data: &Path, disk: &mut Disk) {
    let data = normal_path(&data.to_string_lossy(), "").map(|d| key_of(&d));
    let places = traces.iter().filter(|t| !t.path.contains("://"));
    disk.look_for_repos(places.map(folder_of));
    let papers = items.all.len();
    items.all.reserve(traces.len());
    items.at.reserve(traces.len());
    // Per folder of a file, or folder: its item, the length of the path of
    // the repository it lies in, and whether it is noise.
    let mut places: HashMap<&str, (usize, Option<usize>, bool)> = HashMap::new();
    for (n, t) in traces.iter().enumerate() {
        if let Some(i) = items.at.get(&t.key).copied().filter(|i| *i < papers) {
            items.all[i].turns.extend(&t.turns);
            continue;
        }
        if t.path.contains("://") {
            let i = items.at(&t.path, &t.key, Kind::Page);
            let page = &mut items.all[i];
            page.doc.name = fold_name(&format!("{} {}", t.title.as_deref().unwrap_or(""), t.path));
            page.title.clone_from(&t.title);
            page.turns.extend(&t.turns);
            continue;
        }
        let folder = folder_of(t);
        let (at, in_repo, noise) = *places.entry(folder).or_insert_with(|| {
            let noise = skip.holds(folder);
            // The data folder may be a repository: its folders are areas.
            let repo = disk
                .repo_of(folder)
                .filter(|(root, _)| Some(key_of(root)) != data);
            let in_repo = repo.as_ref().map(|(root, _)| root.len());
            let i = match repo {
                Some((root, worktree)) => {
                    let i = items.at(&root, &key_of(&root), Kind::Repo);
                    items.all[i].worktree = worktree;
                    i
                }
                None => items.at(folder, &key_of(folder), Kind::Folder),
            };
            items.all[i].noise = noise;
            (i, in_repo, noise)
        });
        let kind = kind_of(&t.path);
        if t.file && (in_repo.is_none() || kind != FileKind::Other) {
            let i = items.at(&t.path, &t.key, Kind::File);
            let f = &mut items.all[i];
            f.noise = noise;
            f.doc.factor = match kind {
                FileKind::Document => 1.0,
                FileKind::Image => 0.8,
                FileKind::Other => 0.5,
            };
            f.turns.extend(&t.turns);
        }
        let place = &mut items.all[at];
        place.turns.extend(&t.turns);
        if t.file {
            // The repository, or the project it is the place of, stands for
            // its source files.
            if let Some(root) = in_repo {
                let rel = t.path.get(root..).unwrap_or(&t.path);
                place.doc.text.push('\n');
                place
                    .doc
                    .text
                    .push_str(&fold_name(rel.trim_start_matches('/')));
            }
            place.files.push(n);
        }
    }
}

/// The files known by name only: those of the index roots, and those
/// directly in the folders the chats wrote in or were started in and in those
/// of a project. How many folders were not read to their end, and which lie
/// behind a link or on a drive that is not there.
fn named(
    items: &mut Items<'_>,
    src: &Sources<'_>,
    data: &Path,
    disk: &mut Disk,
) -> (usize, Vec<String>) {
    let whole = |p: &String| data.join(p).to_string_lossy().replace('\\', "/");
    let mut files: Vec<String> = src.names.iter().map(whole).collect();
    let own = Skip::of(std::iter::once(&*data.to_string_lossy()));
    let made = |how: Reach| !matches!(how, Reach::Read | Reach::Given);
    let of_work = items.all.iter().filter(|i| {
        let folder = matches!(i.of, Of::Path) && i.doc.kind == Kind::Folder && !i.noise;
        folder && i.turns.iter().any(|(_, how)| made(*how))
    });
    let mut folders: Vec<String> = of_work.map(|i| i.path.clone()).collect();
    let places = src.projects.iter().flat_map(|p| &p.where_);
    for p in places.filter_map(|w| normal_path(&whole(w), "")) {
        let known = folders.iter().any(|f| key_of(f) == key_of(&p));
        if !known && !src.skip.holds(&p) && disk.repo_of(&p).is_none() {
            folders.push(p);
        }
    }
    // The walk of the data folder has its own rules.
    folders.retain(|f| !own.holds(f) && crate::on_disk::here(f));
    // When the disk stopped answering, it is not known which of them lie in
    // a repository.
    if folders.first().is_some_and(|f| disk.exists(f).is_none()) {
        return (folders.len(), Vec::new());
    }
    let listed = crate::on_disk::list(folders, src.list_time);
    files.extend(listed.files);
    for path in files {
        if items.at.contains_key(&key_of(&path)) {
            continue;
        }
        let factor = match kind_of(&path) {
            FileKind::Other => NAME_ONLY / 2.0,
            _ => NAME_ONLY,
        };
        let above = parent(&path).unwrap_or("");
        let near = above.rsplit('/').take(2).collect::<Vec<_>>().join(" ");
        let i = items.at(&path, &key_of(&path), Kind::OnDisk);
        let item = &mut items.all[i];
        item.doc.text = fold(&near);
        item.doc.factor = factor;
    }
    (listed.cut, listed.away)
}

/// Links every item to the messages typed beside it; a turn whose message
/// has no words (a picture) to the one before it.
fn beside(items: &mut Items<'_>, turns: &[&ChatMessage]) {
    let mut order: Vec<usize> = (0..turns.len()).collect();
    order.sort_by_key(|i| (&turns[*i].session, &turns[*i].time, turns[*i].position));
    let mut said: Vec<Option<usize>> = vec![None; turns.len()];
    let mut chats: Vec<Item> = Vec::new();
    let mut last: Option<usize> = None;
    for i in order {
        let m = turns[i];
        if chats.last().is_none_or(|c| c.path != m.session) {
            last = None;
            chats.push(Item {
                of: Of::Chat,
                doc: Doc {
                    factor: 0.7,
                    ..doc(Kind::Chat, "", "")
                },
                path: m.session.clone(),
                ..Item::default()
            });
        }
        if !m.text.is_empty() {
            last = Some(i);
            if let Some(c) = chats.last_mut() {
                c.doc.beside.push((i, 1.0));
                c.doc.date = c.doc.date.take().max(when(m).map(str::to_string));
            }
        }
        said[i] = last;
    }
    for item in &mut items.all {
        if item.turns.is_empty() {
            continue;
        }
        // Per message the strongest way.
        let by_way = item.turns.iter();
        let by_way = by_way.filter_map(|(n, how)| Some((said[*n]?, weight(*how))));
        let mut best: Vec<(usize, f64)> = by_way.collect();
        best.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)));
        best.dedup_by_key(|x| x.0);
        // What many messages touched is about none of them in particular.
        let many = 1.0 + 0.25 * (best.len().max(1) as f64).ln();
        item.doc.beside = best.into_iter().map(|(m, w)| (m, w / many)).collect();
        let newest = item.turns.iter().filter_map(|(n, _)| when(turns[*n])).max();
        if item.doc.date.is_none() {
            item.doc.date = newest.map(str::to_string);
        }
        if item.noise {
            item.doc.factor *= NOISE;
        }
        if item.worktree {
            item.doc.factor *= 0.6;
        }
    }
    items.all.extend(chats);
}

/// One item per chat for what was pasted into it: text from elsewhere,
/// linked to no file, so that it brings up nothing but itself.
fn pasted(items: &mut Items<'_>, turns: &[&ChatMessage], typed: &mut Vec<String>, first: usize) {
    let mut chats: BTreeMap<&str, Item> = BTreeMap::new();
    for (n, m) in turns.iter().enumerate() {
        for (b, p) in m.pastes.iter().enumerate() {
            let at = first + typed.len();
            typed.push(fold(&p.text));
            let item = chats.entry(&m.session).or_insert_with(|| Item {
                doc: doc(Kind::Pasted, "", ""),
                path: m.session.clone(),
                ..Item::default()
            });
            item.doc.beside.push((at, 1.0));
            item.doc.date = item.doc.date.take().max(when(m).map(str::to_string));
            match &mut item.of {
                Of::Pasted(blocks) => blocks.push((at, n, b)),
                of => *of = Of::Pasted(vec![(at, n, b)]),
            }
        }
    }
    items.all.extend(chats.into_values());
}

/// The answer to `asked` from `src`: at most `limit` items that hold every
/// word of a wording, then the nearest.
pub(crate) fn answer(src: &Sources<'_>, asked: &Asked, limit: usize, disk: &mut Disk) -> Answered {
    let data = src.data;
    let mut booked = Vec::new();
    let mut checked = src.facts.map(|f| CheckedValues::new(f));
    let mut items = recorded(src, data, &mut booked, src.turns.len(), checked.as_mut());
    let traces = traces(&src.turns);
    worked_on(&mut items, &traces, &src.skip, data, disk);
    let (not_listed, away) = named(&mut items, src, data, disk);
    beside(&mut items, &src.turns);
    pasted(&mut items, &src.turns, &mut booked, src.turns.len());
    let typed: Vec<&str> = src
        .turns
        .iter()
        .map(|m| m.folded.as_str())
        .chain(booked.iter().map(String::as_str))
        .collect();
    let docs: Vec<Doc> = items
        .all
        .iter_mut()
        .map(|i| std::mem::take(&mut i.doc))
        .collect();
    let mut found = rank(asked, &docs, &typed);
    // Temporary files only when there is nothing else.
    let real = |m: &Match| !items.all[m.doc].noise && docs[m.doc].kind != Kind::Pasted;
    if found.iter().any(|m| m.full && real(m)) {
        found.retain(|m| !items.all[m.doc].noise);
    }
    let mut total = found.iter().filter(|m| m.full).count();
    let near = found.split_off(total);
    let none = ChatWork::default();
    let mut show = Show {
        src,
        asked,
        items: &items.all,
        traces: &traces,
        docs: &docs,
        origins: Origins::of(src.work.unwrap_or(&none), &src.turns),
        checked,
        disk,
    };
    let mut told = HashSet::new();
    let (hits, quoted) = show.best(found, limit, &mut told);
    total -= quoted;
    let near = if total < NEAREST {
        show.best(near, NEAREST, &mut told).0
    } else {
        Vec::new()
    };
    let line = |(m, mut h): (Match, Shown)| {
        if !m.full {
            h.holds = asked.words_at(&m.found);
            h.missing = asked.words_at(&m.missing);
        }
        h
    };
    let hits: Vec<Shown> = hits.into_iter().map(line).collect();
    let no_file = hits.iter().all(Shown::no_file);
    Answered {
        total,
        hits,
        nearest: near.into_iter().map(line).collect(),
        not_listed,
        not_looked_in: if no_file { away } else { Vec::new() },
    }
}

/// Makes the lines.
struct Show<'s, 'a> {
    src: &'s Sources<'a>,
    asked: &'s Asked,
    items: &'s [Item<'a>],
    traces: &'s [Trace],
    docs: &'s [Doc],
    origins: Origins<'s>,
    checked: Option<CheckedValues<'s>>,
    disk: &'s mut Disk,
}

/// A message, by chat and number.
type Said = (String, Option<usize>);

impl Show<'_, '_> {
    /// The first `limit` of `found`, after what is not current or gone was
    /// moved back. A chat whose message an earlier line quotes is left out,
    /// and counted.
    fn best(
        &mut self,
        found: Vec<Match>,
        limit: usize,
        told: &mut HashSet<Said>,
    ) -> (Vec<(Match, Shown)>, usize) {
        let mut all: Vec<(Match, Shown, Vec<Said>)> = Vec::new();
        for m in found.into_iter().take(LOOKED_AT * limit) {
            let (mut h, less, quoted) = self.one(&m);
            h.score = shown_score(m.score * less);
            all.push((m, h, quoted));
        }
        // A decision comes before the message it quotes.
        let mut said: HashMap<Said, f64> = HashMap::new();
        for (_, h, quoted) in all.iter().filter(|x| x.1.kind == Kind::Chat) {
            said.extend(quoted.iter().map(|q| (q.clone(), h.score)));
        }
        for (_, h, quoted) in all.iter_mut().filter(|x| x.1.kind == Kind::Decision) {
            let of_chat = quoted.iter().filter_map(|q| said.get(q));
            h.score = of_chat.fold(h.score, |a, b| a.max(*b));
        }
        let last = |h: &Shown| h.kind == Kind::Pasted;
        let first = |h: &Shown| h.kind == Kind::Decision;
        all.sort_by(|a, b| {
            let by_kind = last(&a.1).cmp(&last(&b.1));
            by_kind
                .then_with(|| b.1.score.total_cmp(&a.1.score))
                .then_with(|| first(&b.1).cmp(&first(&a.1)))
        });
        let (mut out, mut left) = (Vec::new(), 0);
        for (m, mut h, quoted) in all {
            if out.len() == limit {
                break;
            }
            let known = quoted.iter().any(|q| told.contains(q));
            if known && h.kind == Kind::Chat {
                left += 1;
                continue;
            }
            // Its words were quoted above.
            if known && let Some(i) = h.line.find(": \"").filter(|_| h.kind != Kind::Decision) {
                h.line.truncate(i);
            }
            told.extend(quoted);
            out.push((m, h));
        }
        (out, left)
    }

    /// The line of one match, how much less it counts than ranked, and the
    /// messages it quotes.
    fn one(&mut self, m: &Match) -> (Shown, f64, Vec<Said>) {
        let (item, doc) = (&self.items[m.doc], &self.docs[m.doc]);
        let words = self.asked.words_at(&m.found);
        let mut h = Shown {
            kind: doc.kind,
            ..Shown::empty()
        };
        let mut less = 1.0;
        // The message that matched, else the newest turn.
        let turn = m.beside.or_else(|| {
            let newest = item
                .turns
                .iter()
                .max_by_key(|(n, _)| when(self.src.turns[*n]));
            newest.map(|x| x.0)
        });
        let turn = turn.and_then(|n| self.src.turns.get(n).copied());
        let touch = turn.map(|t| self.origins.touch(t));
        let said = touch.as_ref().map(|t| (t.session.clone(), t.position));
        let origin = touch.as_ref().map(|t| t.render(&mut HashSet::new()));
        let mut paper = |hit: Option<Hit>, h: &mut Shown| {
            let Some(hit) = hit else { return };
            if !hit.current {
                less = NOT_CURRENT;
            }
            h.line = hit.render_line();
            h.item = json!(hit);
            h.paper = Some(hit);
            h.more
                .extend(origin.iter().map(|o| format!("worked on {o}")));
        };
        match &item.of {
            &Of::Sheet(i) => {
                let hit = self
                    .src
                    .facts
                    .and_then(|f| Some(sheet_hit(f.sheets().get(i)?, f.states(), &words)));
                paper(hit, &mut h);
            }
            &Of::Entry(i) => {
                let hit = self
                    .src
                    .index
                    .zip(self.checked.as_mut())
                    .and_then(|(v, c)| {
                        let e = v.index.entries().get(i)?;
                        Some(entry_hit(e, v.mark(e), c, &words))
                    });
                paper(hit, &mut h);
            }
            &Of::Payee(p) => {
                let list = self.src.txns.iter().filter(|t| t.payee == p);
                paper(payee_hit(p, &list.collect::<Vec<_>>(), &words), &mut h);
            }
            &Of::Decision(i) => {
                let r = self.src.records[i].clone();
                let id = r.id.clone();
                // What to ask first is decided for the hits only: it may
                // read their chats.
                let data = self.src.data;
                let view = self
                    .src
                    .run
                    .with_views(|v| europenny_sessions::records_for_view(data, vec![r], v));
                if let Some(d) = view.iter().find(|r| r.id == id).map(decision_hit) {
                    h.line = d.render_line();
                    h.item = json!(d);
                    return (h, less, vec![(d.session, Some(d.position))]);
                }
            }
            &Of::Log(i) => {
                let l = log_hit(&self.src.logs[i]);
                h.line = l.render_line(&words);
                h.item = json!(l);
            }
            &Of::Project(i) => {
                let p = crate::sessions::project_hit(&self.src.projects[i], self.src.data);
                h.line = p.render_line();
                h.item = json!(p);
                h.more.extend(self.files(item, m, &words).1);
                h.more
                    .extend(origin.iter().map(|o| format!("worked on {o}")));
            }
            Of::Chat => {
                if let Some(t) = turn {
                    let more = doc.beside.iter().filter(|(n, _)| {
                        let text = &self.src.turns[*n].folded;
                        // A short word as it stands in the one shown.
                        let like = |w: &str| {
                            text.contains(w)
                                && (!short(w) || stands(text, w).best >= stands(&t.folded, w).best)
                        };
                        Some(*n) != m.beside && words.iter().all(|w| like(w))
                    });
                    let more = more.count();
                    let snippet = around(&t.text, &words);
                    // What was decided there and holds no more.
                    let replaced = self.src.records.iter().find(|r| {
                        r.state == RecordState::Superseded
                            && (&r.session, r.position) == (&t.session, t.position)
                    });
                    let replaced = replaced.map(|r| one_line(&r.topic));
                    h.line = format!(
                        "chat {} message {}, {}{}, the person's words: {snippet}{}{}{}{}",
                        one_line(&t.session),
                        t.position,
                        day(t.time.as_deref()).as_deref().unwrap_or("undated"),
                        touch
                            .as_ref()
                            .and_then(|t| t.client)
                            .map_or(String::new(), |c| format!(" ({})", c.label())),
                        replaced
                            .as_ref()
                            .map_or(String::new(), |r| format!(" [replaced since: {r}]")),
                        // Where it was, for a chat that made nothing.
                        t.folders
                            .first()
                            .map_or(String::new(), |f| format!(" [in {}]", one_line(f))),
                        match t.pasted {
                            0 => String::new(),
                            n => format!(" [with {n} characters pasted]"),
                        },
                        match more {
                            0 => String::new(),
                            n => format!(" (+{n} more messages; session_digest)"),
                        }
                    );
                    h.item = json!({"session": t.session, "position": t.position,
                        "date": day(t.time.as_deref()), "snippet": snippet,
                        "folder": t.folders.first(), "pasted": t.pasted, "more_messages": more,
                        "replaced_since": replaced});
                }
            }
            Of::Pasted(blocks) => {
                let block = blocks.iter().find(|x| Some(x.0) == m.beside);
                let found = block.and_then(|(_, n, b)| {
                    let t = self.src.turns.get(*n)?;
                    Some((t, t.pastes.get(*b)?))
                });
                if let Some((t, p)) = found {
                    let snippet = around(&p.text, &words);
                    let date = day(t.time.as_deref());
                    h.line = format!(
                        "pasted in chat {} message {}, {}, text from elsewhere, not the person's words: \"{snippet}\"",
                        one_line(&t.session),
                        t.position,
                        date.as_deref().unwrap_or("undated"),
                    );
                    h.item = json!({"session": t.session, "position": t.position,
                        "date": date, "from_elsewhere": true, "snippet": snippet});
                }
            }
            Of::Path if doc.kind == Kind::OnDisk => {
                h.line = format!("on disk, not read: {}", item.path);
                h.item = json!({"path": item.path});
            }
            Of::Path => {
                let how = item.turns.iter().map(|t| t.1).min();
                let exists = match doc.kind {
                    Kind::Page => Some(true),
                    _ => self.disk.exists(&item.path),
                };
                if exists == Some(false) {
                    less = GONE;
                }
                // Of a place it is said of its files.
                let said_how = matches!(doc.kind, Kind::File | Kind::Page);
                let title = item.title.iter().map(|t| format!("\"{}\" ", one_line(t)));
                h.line = format!(
                    "{} {}{}{}{}{}{}{}",
                    doc.kind.label(),
                    title.collect::<String>(),
                    item.path,
                    how.filter(|_| said_how).map_or("", Reach::tag),
                    tag(exists),
                    if item.worktree { " [worktree]" } else { "" },
                    if item.noise { " [temporary]" } else { "" },
                    origin.iter().map(|o| format!(", {o}")).collect::<String>()
                );
                let (files, line) = self.files(item, m, &words);
                h.more.extend(line);
                h.item = json!({"path": item.path, "title": item.title, "exists": exists,
                    "worktree": item.worktree, "how": how, "files": files, "files_total": item.files.len(),
                    "last": touch});
            }
        }
        (h, less, said.into_iter().collect())
    }

    /// The files of a place to name, and the line that does: those whose path
    /// holds a word asked for, those of the message that matched, the
    /// documents. What is gone is counted, and named only when its own name
    /// holds such a word.
    fn files(
        &mut self,
        item: &Item<'_>,
        m: &Match,
        words: &[String],
    ) -> (Vec<String>, Option<String>) {
        let rel = |p: &'_ str| -> String {
            let rel = p.get(item.path.len()..).unwrap_or(p);
            rel.trim_start_matches('/').to_string()
        };
        let holds = |text: &str| {
            let text = fold(text);
            words.iter().any(|w| text.contains(w.as_str()))
        };
        let mut files: Vec<(u8, bool, &str)> = Vec::new();
        for t in item.files.iter().filter_map(|n| self.traces.get(*n)) {
            let low = if holds(&rel(&t.path)) {
                0
            } else if t.turns.iter().any(|(n, _)| Some(*n) == m.beside) {
                1
            } else {
                2
            };
            files.push((low, kind_of(&t.path) != FileKind::Document, &t.path));
        }
        files.sort();
        let (mut names, mut asked_for, mut gone) = (Vec::new(), Vec::new(), 0);
        for (_, _, path) in files.iter().take(FILES_ASKED) {
            if names.len() == FILES {
                break;
            }
            let exists = self.disk.exists(path);
            let name = format!("{}{}", rel(path), tag(exists));
            if exists != Some(false) {
                names.push(name);
            } else if holds(path.rsplit('/').next().unwrap_or(path)) {
                asked_for.push(name);
            } else {
                gone += 1;
            }
        }
        let room = FILES - names.len();
        gone += asked_for.len().saturating_sub(room);
        names.extend(asked_for.into_iter().take(room));
        let rest = [
            (files.len() - names.len() - gone, "more files"),
            (gone, "no longer there"),
        ];
        let rest = rest.iter().filter(|(n, _)| *n > 0);
        let rest: Vec<String> = rest.map(|(n, what)| format!("{n} {what}")).collect();
        let mut line = names.join(", ");
        if !rest.is_empty() {
            line.push_str(&format!(" + {}", rest.join(", ")));
        }
        let line = line.trim_start().to_string();
        (names, (!line.is_empty()).then_some(line))
    }
}

/// As `recent_work` says it.
fn tag(exists: Option<bool>) -> &'static str {
    match exists {
        Some(false) => " [no longer there]",
        Some(true) => "",
        None => " [not checked]",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn turn(session: &str, position: usize, text: &str, files: &[&str]) -> ChatMessage {
        ChatMessage {
            session: session.to_string(),
            position,
            time: Some(format!("2026-12-0{position}T09:00:00Z")),
            text: text.to_string(),
            folded: fold(text),
            files: files.iter().map(|f| f.to_string()).collect(),
            ..ChatMessage::default()
        }
    }

    /// The lines found in `turns`, with the folder `at` standing as `~`.
    fn found(at: &str, turns: &[ChatMessage], words: &[&str]) -> Vec<String> {
        let a = asked_of(turns, words);
        a.hits.iter().map(|h| h.line.replace(at, "~")).collect()
    }

    fn asked_of(turns: &[ChatMessage], words: &[&str]) -> Answered {
        asked_with(turns, words, &[], &[])
    }

    fn asked_with(
        turns: &[ChatMessage],
        words: &[&str],
        projects: &[Project],
        records: &[Record],
    ) -> Answered {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        let asked = Asked::of(None, &words).unwrap().unwrap();
        let run = ServerRun::new();
        let src = Sources {
            turns: turns.iter().collect(),
            projects,
            records,
            ..Sources::new(Path::new("none"), &run)
        };
        let mut disk = Disk::new(Duration::from_secs(120));
        answer(&src, &asked, 8, &mut disk)
    }

    /// A project stands for its repository with the names of its source
    /// files, and its folder is listed; a folder only read from is not.
    #[test]
    fn a_project_does_not_hide_what_is_in_it() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        for d in ["code/tool/.git", "code/tool/src", "plans", "library"] {
            std::fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        let core = format!("{at}/code/tool/src/importer_core.rs");
        for f in ["plans/skizze.png", "library/sketch.png", "library/a.md"] {
            std::fs::write(tmp.path().join(f), "x").unwrap();
        }
        std::fs::write(&core, "x").unwrap();
        let project: Project = serde_json::from_value(json!({
            "title": "Shed", "goal": "Build it.", "state": "active", "since": "2026-12-01",
            "where": [format!("{at}/code/tool"), format!("{at}/plans")], "created_by": "full"}))
        .unwrap();
        let mut turns = [
            turn("s", 1, "Make it faster.", &[&core]),
            turn("s", 2, "Compare it.", &[]),
        ];
        turns[1].read = vec![format!("{at}/library/a.md")];
        let of = |words: &[&str]| {
            let a = asked_with(&turns, words, std::slice::from_ref(&project), &[]);
            let lines = a.hits.iter().map(|h| h.line.replace(&at, "~"));
            lines.collect::<Vec<_>>()
        };
        let lines = of(&["importer_core"]);
        assert!(lines[0].starts_with("project "), "{lines:#?}");
        assert_eq!(of(&["skizze"]), ["on disk, not read: ~/plans/skizze.png"]);
        assert!(of(&["sketch"]).is_empty());
    }

    /// Three files are named that are there; the gone are counted, unless
    /// their own name was asked for.
    #[test]
    fn files_that_are_gone_come_last_and_are_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        std::fs::create_dir_all(tmp.path().join("shed/.git")).unwrap();
        std::fs::write(tmp.path().join("shed/z.md"), "x").unwrap();
        let mut files: Vec<String> = (0..5).map(|i| format!("{at}/shed/tree/a{i}.md")).collect();
        files.push(format!("{at}/shed/tree/roof.md"));
        files.push(format!("{at}/shed/z.md"));
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let turns = [turn("s", 1, "Paint it.", &files)];
        let more = |words: &str| {
            let a = asked_of(&turns, &[words]);
            let repo = a.hits.iter().find(|h| h.kind == Kind::Repo).unwrap();
            repo.more.clone()
        };
        assert_eq!(more("shed"), ["z.md + 6 no longer there"]);
        assert_eq!(
            more("shed roof"),
            ["z.md, tree/roof.md [no longer there] + 5 no longer there"]
        );
    }

    /// One long chat worked on many things: a word typed at one turn brings
    /// up what that turn touched, not the rest.
    #[test]
    fn a_word_of_a_long_chat_brings_up_its_own_turn_only() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        std::fs::create_dir_all(tmp.path().join("code/meter/.git")).unwrap();
        let [ledger, conf, doc] = ["health/ledger.md", "etc/app.toml", "code/meter/docs/a.md"]
            .map(|p| format!("{at}/{p}"));
        let turns = [
            turn("s", 1, "Note the visit at the dentist.", &[&ledger]),
            turn("s", 2, "Raise the timeout.", &[&conf]),
            turn("s", 3, "Describe the calibration.", &[&doc]),
        ];
        let lines = found(&at, &turns, &["calibration"]);
        assert!(
            lines
                .iter()
                .all(|l| !l.contains("ledger") && !l.contains("toml")),
            "{lines:#?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("code/meter/docs/a.md")),
            "{lines:#?}"
        );
        // The kind asked for comes first; its word need not occur.
        let lines = found(&at, &turns, &["meter repo"]);
        assert!(lines[0].starts_with("repo ~/code/meter"), "{lines:#?}");
        assert!(lines.iter().all(|l| !l.contains("ledger")), "{lines:#?}");
        // A name and a word of another turn are the nearest, no answer.
        assert!(found(&at, &turns, &["ledger timeout"]).is_empty());
        let a = asked_of(&turns, &["ledger timeout"]);
        let near = &a.nearest[0];
        assert!(near.line.contains("health/ledger.md"), "{}", near.line);
        assert_eq!(near.holds, ["ledger"]);
        assert_eq!(near.missing, ["timeout"]);
    }

    /// A script wrote the picture and no command named it: it is found by the
    /// words of its name, in the folder the chat worked in and not below, after
    /// what is described.
    #[test]
    fn a_name_on_disk_is_found_and_ranked_below() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        for d in ["work/print/below", "code/tool/.git", "tmp"] {
            std::fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        for f in [
            "work/print/shelf-bracket-front.png",
            "work/print/below/bracket-old.png",
            "code/tool/bracket.md",
            "work/print/bracket.md",
        ] {
            std::fs::write(tmp.path().join(f), "x").unwrap();
        }
        let mut turns = [
            turn("s", 1, "Render it once more.", &[]),
            turn("s", 2, "And the tool.", &[]),
            turn(
                "s",
                3,
                "Describe the bracket.",
                &[&format!("{at}/work/print/bracket.md")],
            ),
        ];
        turns[0].folders = vec![format!("{at}/work/print")];
        turns[1].folders = vec![format!("{at}/code/tool")];
        let lines = found(&at, &turns, &["bracket"]);
        assert!(
            lines[0].starts_with("file ~/work/print/bracket.md"),
            "{lines:#?}"
        );
        let disk: Vec<&String> = lines.iter().filter(|l| l.starts_with("on disk")).collect();
        let want = "on disk, not read: ~/work/print/shelf-bracket-front.png";
        assert_eq!(disk, [want], "{lines:#?}");
        // The folder's name completes the file's, and says nothing alone.
        assert_eq!(found(&at, &turns, &["print front"]), [want]);
        let lines = found(&at, &turns, &["print"]);
        assert!(
            lines.iter().all(|l| !l.starts_with("on disk")),
            "{lines:#?}"
        );
    }

    /// What was pasted is found, once per chat, marked and after everything
    /// else; it does not bring up what the chat worked on.
    #[test]
    fn pasted_text_is_found_last_and_raises_nothing() {
        let at = "C:/none";
        let pasted = |mut m: ChatMessage, texts: &[&str]| {
            let of = |t: &&str| europenny_sessions::Paste {
                text: t.to_string(),
                more: 0,
            };
            m.pastes = texts.iter().map(of).collect::<Vec<_>>().into();
            m
        };
        let ledger = format!("{at}/health/ledger.md");
        let mut turns = vec![pasted(
            turn("s", 1, "Compare this with ours.", &[&ledger]),
            &[
                "The glacier tariff starts in May.",
                "A second glacier offer.",
            ],
        )];
        // Only the paste holds the word: one hit, and no file.
        let lines = found(at, &turns, &["glacier"]);
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].starts_with("pasted in chat s message 1, 2026-12-01, text from elsewhere, not the person's words: \""), "{lines:#?}");
        assert!(lines[0].contains("glacier"), "{lines:#?}");
        // The file is found by its own words, and the paste is not.
        let lines = found(at, &turns, &["ledger"]);
        assert!(
            lines[0].starts_with("file ~/health/ledger.md"),
            "{lines:#?}"
        );
        assert!(lines.iter().all(|l| !l.starts_with("pasted")), "{lines:#?}");
        // The person's words and a file, however weak, come before it.
        let lines = found(at, &turns, &["compare", "tariff"]);
        assert!(lines.iter().any(|l| l.starts_with("file ")), "{lines:#?}");
        let last = lines.iter().position(|l| l.starts_with("pasted"));
        assert_eq!(last, Some(lines.len() - 1), "{lines:#?}");
        turns.push(turn(
            "t",
            2,
            "Is the glacier far away from the old town and the lake?",
            &[],
        ));
        turns.push(turn("u", 3, "Go on.", &[&format!("{at}/x/myglaciers.py")]));
        let lines = found(at, &turns, &["glacier"]);
        let kinds: Vec<&str> = lines.iter().filter_map(|l| l.split(' ').next()).collect();
        assert_eq!(kinds.last(), Some(&"pasted"), "{lines:#?}");
        assert!(
            kinds.contains(&"chat") && kinds.contains(&"file"),
            "{lines:#?}"
        );
    }

    /// 120 decisions and 360 log lines of six invented engagements. For 24
    /// questions about a decision its place is the same with and without the
    /// log lines, or one lower at most where a log line says more; what only
    /// a log line holds is found first.
    #[test]
    fn log_lines_do_not_drown_decisions() {
        const CLIENTS: [&str; 6] = ["alder", "birch", "cedar", "dahlia", "elm", "fir"];
        const THINGS: [&str; 20] = [
            "connector",
            "export",
            "login",
            "archive",
            "training",
            "backup",
            "report",
            "gateway",
            "schema",
            "mailbox",
            "calendar",
            "licence",
            "sandbox",
            "firewall",
            "dashboard",
            "invoice",
            "webhook",
            "migration",
            "glossary",
            "scheduler",
        ];
        const HOW: [&str; 4] = ["weekly", "encrypted", "manual", "shared"];
        let mut records: Vec<Record> = Vec::new();
        let mut logs: Vec<LogLine> = Vec::new();
        for (c, client) in CLIENTS.iter().enumerate() {
            for (t, thing) in THINGS.iter().enumerate() {
                let how = HOW[(c + t) % 4];
                // Half of them name the thing in the quote only.
                let topic = match t % 2 {
                    0 => format!("{thing}-choice"),
                    _ => format!("choice-{t}"),
                };
                let mut r: Record = serde_json::from_value(json!({
                    "area": format!("projects/{client}"), "topic": topic,
                    "kind": "decision", "state": "current", "text": format!("The {thing} is {how}."),
                    "quote": format!("At {client} we want the {thing} to be {how}, that is settled."),
                    "session": format!("d-{c}-{t}"), "position": 1, "stated": "2026-11-10T09:00:00Z",
                    "recorded": "2026-11-10T09:00:00Z", "by": "full", "format": "origin"}))
                .unwrap();
                r.id = format!("d-{c:02}{t:02}");
                records.push(r);
                for n in 0..3 {
                    logs.push(LogLine {
                        area: format!("projects/{client}"),
                        at: format!("2026-12-{:02}T09:00:00Z", 1 + (t + n) % 20),
                        session: format!("l-{c}-{t}-{n}"),
                        done: format!(
                            "Worked on the {thing} at {client}, step {n}: {how} variant tried, {thing} settings compared."
                        ),
                        open: (n == 2).then(|| format!("Show the {how} {thing} to the team.")),
                        strand: (n > 0).then(|| thing.to_string()),
                        strand_state: (n > 0).then(|| "open".to_string()),
                    });
                }
            }
        }
        logs[200].done = "Throttling solved by batching forty calls per request.".into();
        let run = ServerRun::new();
        let place = |logs: &[LogLine], q: &str, want: &dyn Fn(&Shown) -> bool| {
            let src = Sources {
                records: &records,
                logs,
                ..Sources::new(Path::new("none"), &run)
            };
            let asked = Asked::of(Some(q), &[]).unwrap().unwrap();
            let mut disk = Disk::new(Duration::from_secs(120));
            let a = answer(&src, &asked, 8, &mut disk);
            a.hits.iter().position(want)
        };
        let (mut same, mut lower, mut lost) = (0, 0, 0);
        for i in 0..24 {
            let (c, t) = (i % 6, (i * 7) % 20);
            let id = format!("d-{c:02}{t:02}");
            let q = format!("{} {}", CLIENTS[c], THINGS[t]);
            let is = |h: &Shown| h.item["id"] == id.as_str();
            match (place(&[], &q, &is), place(&logs, &q, &is)) {
                (Some(a), Some(b)) if a == b => same += 1,
                (Some(_), Some(_)) => lower += 1,
                _ => lost += 1,
            }
        }
        eprintln!("decision asked for: same place {same}, lower {lower}, lost {lost} of 24");
        assert_eq!((same, lower, lost), (24, 0, 0));
        // One word all share: still the decisions first.
        let is_log = |h: &Shown| h.kind == Kind::Log;
        assert_eq!(place(&logs, "connector", &is_log), Some(6));
        // What only the log holds.
        assert_eq!(place(&[], "throttling batching", &is_log), None);
        assert_eq!(place(&logs, "throttling batching", &is_log), Some(0));
    }

    /// A log line is labelled as the session's words of its day.
    #[test]
    fn a_log_line_is_no_decision() {
        let logs = [LogLine {
            area: "projects/alder".into(),
            at: "2026-12-19T09:00:00Z".into(),
            session: "s-1".into(),
            done: "Limit solved by batching.".into(),
            open: Some("Tell Alder about the batching.".into()),
            strand: Some("rate-limit".into()),
            strand_state: Some("ended 2026-12-20".into()),
        }];
        let run = ServerRun::new();
        let src = Sources {
            logs: &logs,
            ..Sources::new(Path::new("none"), &run)
        };
        let asked = Asked::of(Some("batching"), &[]).unwrap().unwrap();
        let a = answer(&src, &asked, 8, &mut Disk::new(Duration::from_secs(120)));
        let t = a.render();
        assert!(
            t.starts_with("log [projects/alder / rate-limit], 2026-12-19, the session's words: done: Limit solved by batching.; open: Tell Alder about the batching. (session s-1) [strand ended 2026-12-20]\n"),
            "{t}"
        );
        assert!(t.contains("not the person's: no decision"), "{t}");
        assert!(a.hits[0].no_file());
    }

    /// Whatever number of turns and chats touched a path, it is one hit.
    #[test]
    fn a_path_is_one_hit() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        let f = format!("{at}/papers/boiler-offer.md");
        let turns = [
            turn("a", 1, "Compare the boiler offer.", &[&f]),
            turn("a", 2, "Shorten the boiler offer.", &[&f]),
            turn("b", 3, "Send the boiler offer.", &[&f]),
        ];
        let lines = found(&at, &turns, &["boiler", "offer"]);
        let same = lines.iter().filter(|l| l.contains("boiler-offer.md"));
        assert_eq!(same.count(), 1, "{lines:#?}");
        assert!(
            lines[0].starts_with("file ~/papers/boiler-offer.md"),
            "{lines:#?}"
        );
    }
}
