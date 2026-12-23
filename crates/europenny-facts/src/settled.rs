//! What the person said is paid, cancelled or done closes the deadline it
//! names, wherever it is read. See "Deadline" in docs/SCHEMA.md.
//!
//! Derived on every read: no sheet and no index entry is rewritten, so what
//! no longer stands (a later statement) opens the deadline again. A deadline
//! closed wrongly is missed, one left open costs a glance: whatever fits more
//! than one deadline closes none.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::NaiveDate;
use serde::Serialize;

use crate::due::{Matter, same, same_words, tokens, words};
use crate::{FactBase, IndexBase, Sheet, one_line, parse_iso_date, sha256_hex};

/// Written for a subject or an action the paper does not give.
const NONE: &str = "none";

/// Which deadline: the sheet id or indexed file that states it, its date,
/// words, subject and action, and for a paper that stands for itself which
/// document it was. Kept as `<sheet or file> | <date> | <what> | subject:
/// <subject> | action: <action> | document: <mark>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeadlineRef {
    pub place: String,
    pub date: NaiveDate,
    pub what: String,
    /// `none` when the paper names none; `None` when the reference does not
    /// say (written before it was part of it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// As `subject`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The first digits of the hash of the document that stated it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

/// One part of a reference, on one line and without its separator.
fn part(text: &str) -> String {
    one_line(text).replace('|', "/").trim().to_string()
}

fn part_or_none(text: Option<&str>) -> String {
    let s = text.map(part).unwrap_or_default();
    if s.is_empty() { NONE.to_string() } else { s }
}

/// The form a person reads and gives back, without the document's mark.
impl std::fmt::Display for DeadlineRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} | {} | {}", self.place, self.date, part(&self.what))?;
        for (label, value) in [("subject", &self.subject), ("action", &self.action)] {
            if let Some(v) = value {
                write!(f, " | {label}: {v}")?;
            }
        }
        Ok(())
    }
}

/// Take the labelled parts off the end of `rest`, each label once, down to
/// `keep` parts: subject, action, document.
fn labelled(rest: &mut Vec<&str>, keep: usize) -> [Option<String>; 3] {
    let mut out = [None, None, None];
    while rest.len() > keep {
        let Some(last) = rest.last().map(|p| p.trim()) else {
            break;
        };
        let labels = ["subject: ", "action: ", "document: "];
        let found = labels.iter().zip(&mut out).find_map(|(label, slot)| {
            let value = last.strip_prefix(label).filter(|_| slot.is_none())?;
            Some((slot, value))
        });
        let Some((slot, value)) = found else {
            break;
        };
        *slot = Some(value.trim().to_string());
        rest.pop();
    }
    out
}

impl DeadlineRef {
    /// The reference to `d` as `place` states it under `subject`.
    pub fn of(place: &str, d: &crate::Deadline, subject: Option<&str>) -> DeadlineRef {
        DeadlineRef {
            place: place.to_string(),
            date: d.date,
            what: part(&d.what),
            subject: Some(part_or_none(subject)),
            action: Some(part_or_none(d.action.as_deref())),
            document: None,
        }
    }

    /// The whole reference as a record keeps it.
    pub fn stored(&self) -> String {
        match &self.document {
            Some(d) => format!("{self} | document: {d}"),
            None => self.to_string(),
        }
    }

    /// Read what [`DeadlineRef::stored`] and [`DeadlineRef`] write, also
    /// without the labelled parts; `None` for anything else.
    pub fn parse(s: &str) -> Option<DeadlineRef> {
        let mut p = s.splitn(3, " | ");
        let place = p.next()?.trim().to_string();
        let date = parse_iso_date(p.next()?.trim())?;
        let mut rest: Vec<&str> = p.next()?.split(" | ").collect();
        let [subject, action, document] = labelled(&mut rest, 1);
        Some(DeadlineRef {
            place,
            date,
            what: rest.join(" | ").trim().to_string(),
            subject,
            action,
            document,
        })
    }

    /// Whether both name one deadline of one paper; what one of them does
    /// not say does not count.
    pub fn is_one_with(&self, other: &DeadlineRef) -> bool {
        let one = |a: &Option<String>, b: &Option<String>| match (a, b) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        self.place == other.place
            && self.says(other)
            && other.says(self)
            && one(&self.document, &other.document)
    }

    /// Whether this deadline has the date and words of `r`, and the subject
    /// and action where `r` gives them.
    fn says(&self, r: &DeadlineRef) -> bool {
        self.date == r.date
            && same_words(&self.what, &r.what)
            && (r.subject.is_none() || self.subject.is_none() || self.subject == r.subject)
            && match (&self.action, &r.action) {
                (Some(a), Some(b)) => same_words(a, b),
                _ => true,
            }
    }
}

/// A deadline that its paper states as open and that is settled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Closed {
    #[serde(flatten)]
    pub deadline: DeadlineRef,
    /// The person's words with date and chat.
    pub by: String,
}

/// A deadline of a paper, with what decides which are one.
struct Stated {
    at: DeadlineRef,
    subject: Option<String>,
    action: Option<String>,
    /// Stands on a sheet, not in an index entry.
    sheet: bool,
    per_document: bool,
    /// The paper stands for itself, so another one in its place is another
    /// matter: a reference must name the document.
    bound: bool,
    /// What the document may be named by ([`mark`]).
    documents: Vec<String>,
    /// An index entry of a file that lists what other papers state.
    list: bool,
    /// What tells its matter from another one ([`Tells`]).
    tells: Tells,
    /// The paper itself states it as done.
    done: bool,
}

impl Stated {
    fn matter(&self) -> Matter<'_> {
        Matter {
            date: self.at.date,
            subject: self.subject.as_deref(),
            what: &self.at.what,
            action: self.action.as_deref(),
            place: &self.at.place,
            per_document: self.per_document,
        }
    }

    fn fits(&self, r: &DeadlineRef) -> bool {
        let document = match &r.document {
            Some(d) => self.documents.contains(d),
            // A reference from before the document was part of it.
            None => !self.bound || r.subject.is_none() || r.action.is_none(),
        };
        self.at.place == r.place && document && self.at.says(r)
    }
}

/// Reference numbers and the invoice's total by name, in one spelling.
type Tells = BTreeMap<String, BTreeSet<String>>;

const INVOICE_NUMBER: &str = "invoice_number";
const TOTAL: &str = "invoice_total";

/// The kinds of index entries that repeat what other papers state; any other
/// file is a paper of its own.
const LISTS: [&str; 5] = ["ledger", "note", "data", "export", "research"];

fn tell(tells: &mut Tells, name: &str, value: &str) {
    let plain = |s: &str| -> String {
        let s = s.to_lowercase();
        s.chars().filter(|c| c.is_alphanumeric()).collect()
    };
    let name = match plain(name).as_str() {
        "invoicenumber" | "invoiceno" | "invoicenr" | "invoiceid" | "invoice"
        | "rechnungsnummer" | "rechnungsnr" | "rechnung" => INVOICE_NUMBER.to_string(),
        _ => name.trim().to_lowercase(),
    };
    let value = plain(value);
    if !value.is_empty() {
        tells.entry(name).or_default().insert(value);
    }
}

/// The invoice numbers and totals among the facts of `subject`.
fn tell_facts<'a>(
    fb: &FactBase,
    subject: &str,
    facts: impl Iterator<Item = &'a crate::Fact>,
    tells: &mut Tells,
) {
    for f in facts {
        if fb.canonical_key(subject, &f.key) == TOTAL {
            if let crate::Value::Number(n) = &f.value {
                let n = format!("{:.2}", n.round_dp(2));
                tells.entry(TOTAL.to_string()).or_default().insert(n);
            }
            continue;
        }
        let mut one = Tells::new();
        tell(&mut one, &f.key, &f.value.to_string());
        if let Some(v) = one.remove(INVOICE_NUMBER) {
            tells
                .entry(INVOICE_NUMBER.to_string())
                .or_default()
                .extend(v);
        }
    }
}

/// The amounts of money a text names, with two decimals: a number with two
/// decimals, or one beside a currency.
fn amounts(text: &str) -> BTreeSet<String> {
    let t = tokens(text);
    let money = |i: Option<usize>| {
        let currency = ["eur", "euro", "€", "usd", "$", "chf", "gbp", "£"];
        i.and_then(|i| t.get(i))
            .is_some_and(|w| currency.contains(&w.as_str()))
    };
    let amount = |(i, w): (usize, &String)| {
        let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
        let whole = |s: &str| s.replace(['.', ','], "");
        if let Some((a, b)) = w.rsplit_once(['.', ','])
            && b.len() == 2
        {
            return (digits(&whole(a)) && digits(b)).then(|| format!("{}.{b}", whole(a)));
        }
        let beside = money(i.checked_sub(1)) || money(i.checked_add(1));
        (beside && digits(&whole(w))).then(|| format!("{}.00", whole(w)))
    };
    t.iter().enumerate().filter_map(amount).collect()
}

/// Whether both name a reference or a total and none of its values is the
/// same, or one names amounts that are not the other's total.
fn contradict(a: &Stated, b: &Stated) -> bool {
    let apart =
        |(k, x): (&String, &BTreeSet<String>)| b.tells.get(k).is_some_and(|y| x.is_disjoint(y));
    let priced = |x: &Stated, y: &Stated| {
        let action = x.action.as_deref().unwrap_or_default();
        let named = amounts(&format!("{} ; {action}", x.at.what));
        let total = y.tells.get(TOTAL);
        !named.is_empty() && total.is_some_and(|t| t.is_disjoint(&named))
    };
    a.tells.iter().any(apart) || priced(a, b) || priced(b, a)
}

/// Whether `a` and `b` are one matter, so that what settles one settles the
/// other: the same deadline ([`same`]), nothing that contradicts, and a
/// reason to think so. A list repeats what other papers state; two papers
/// must carry one invoice number, or be a file and the sheet made of it. In
/// doubt they are two: one left open costs a glance.
fn one_matter(a: &Stated, b: &Stated) -> bool {
    let number = |x: &Stated| x.tells.get(INVOICE_NUMBER).cloned().unwrap_or_default();
    let one_number = !number(a).is_disjoint(&number(b));
    let one_file = a.sheet != b.sheet && a.documents.iter().any(|d| b.documents.contains(d));
    same(&a.matter(), &b.matter())
        && !contradict(a, b)
        && (a.list || b.list || one_file || one_number)
}

/// How a reference names a document: enough of its hash to tell two apart.
fn mark(sha256: &str) -> String {
    sha256.get(..16).unwrap_or(sha256).to_string()
}

/// What the document of a sheet may be named by: the files it was read
/// from, and for a paper that stands for itself also its date, references
/// and total, which is all there is of one that came without a file.
fn documents_of(fb: &FactBase, s: &Sheet) -> Vec<String> {
    let mut out: Vec<String> = s.originals.iter().map(|o| mark(&o.sha256)).collect();
    if per_document(fb, s.doc_type.as_deref()) {
        let total = |f: &&crate::Fact| fb.canonical_key(&s.subject, &f.key) == "invoice_total";
        let mut own: Vec<String> = s.doc_date.iter().map(|d| format!("date {d}")).collect();
        own.extend(s.refs.iter().map(|(k, v)| format!("ref {k} {v}")));
        let totals = s.facts.iter().filter(total);
        own.extend(totals.map(|f| match &f.value {
            crate::Value::Number(n) => format!("total {}", n.normalize()),
            other => format!("total {other}"),
        }));
        if !own.is_empty() {
            out.push(mark(&sha256_hex(own.join("\n").as_bytes())));
        }
    }
    out
}

fn per_document(fb: &FactBase, kind: Option<&str>) -> bool {
    fb.vocabulary().per_document_type(kind).is_some()
}

fn stated(fb: &FactBase, index: &IndexBase) -> Vec<Stated> {
    let mut out = Vec::new();
    for s in fb.sheets() {
        let per_document = per_document(fb, s.doc_type.as_deref());
        let documents = documents_of(fb, s);
        let mut tells = Tells::new();
        for (k, v) in &s.refs {
            tell(&mut tells, k, v);
        }
        tell_facts(fb, &s.subject, s.facts.iter(), &mut tells);
        out.extend(s.deadlines.iter().map(|d| Stated {
            at: DeadlineRef {
                document: documents.first().cloned(),
                ..DeadlineRef::of(&s.id, d, Some(&s.subject))
            },
            subject: Some(s.subject.clone()),
            action: d.action.clone(),
            sheet: true,
            per_document,
            bound: per_document,
            documents: documents.clone(),
            list: false,
            tells: tells.clone(),
            done: d.done,
        }));
    }
    for e in index.entries() {
        let per_document = per_document(fb, Some(&e.kind));
        // A folder's hash changes with every file in it.
        let bound = per_document && !e.is_folder();
        let documents: Vec<String> = e.sha256.iter().map(|h| mark(h)).collect();
        let list = LISTS.contains(&e.kind.as_str());
        let tells = |subject: Option<&str>| {
            let mut tells = Tells::new();
            let own = e.facts.iter().filter(|f| f.subject.as_deref() == subject);
            let own = own.map(|f| &f.fact);
            tell_facts(fb, subject.unwrap_or_default(), own, &mut tells);
            tells
        };
        out.extend(e.deadlines.iter().map(|d| Stated {
            at: DeadlineRef {
                document: documents.first().filter(|_| bound).cloned(),
                ..DeadlineRef::of(&e.path, &d.deadline, d.subject.as_deref())
            },
            subject: d.subject.clone(),
            action: d.deadline.action.clone(),
            sheet: false,
            per_document,
            bound,
            documents: documents.clone(),
            list,
            tells: tells(d.subject.as_deref()),
            done: d.deadline.done,
        }));
    }
    out
}

/// The one deadline of its paper that `r` names, among all it states, done
/// or not: by date, words, subject and action, and of several that fit the
/// one written exactly so. `None` when none or several fit.
fn pick(all: &[Stated], r: &DeadlineRef) -> Option<usize> {
    let one = |of: &[usize]| (of.len() == 1).then(|| of[0]);
    let fit: Vec<usize> = (0..all.len()).filter(|i| all[*i].fits(r)).collect();
    let written = |i: &usize| {
        let at = &all[*i].at;
        at.what == part(&r.what) && (r.action.is_none() || at.action == r.action)
    };
    one(&fit).or_else(|| one(&fit.iter().copied().filter(written).collect::<Vec<_>>()))
}

/// A deadline its paper states.
#[derive(Debug, Clone)]
pub struct StatedDeadline {
    pub at: DeadlineRef,
    /// The paper itself marks it done: nothing is left to settle, but a
    /// reference may mean it.
    pub done: bool,
    /// Why no reference can name it alone, and what to do about it.
    pub unnamed: Option<&'static str>,
}

const ALIKE: &str = "the paper states it twice with the same date, words, subject and action, so nothing tells which one is meant: give each its own words or action in the paper and in its entry or sheet, then name the one";
const NO_HASH: &str = "nothing tells this document from another one filed in its place (the index entry has no hash of the file, or the sheet no original, date, reference or total): write the entry or sheet again, then name it";

/// Every deadline of every paper, whether settled or not.
pub fn stated_deadlines(fb: &FactBase, index: &IndexBase) -> Vec<StatedDeadline> {
    let all = stated(fb, index);
    let of = |(i, o): (usize, &Stated)| {
        let kept = DeadlineRef::parse(&o.at.stored());
        let found = o.done || kept.and_then(|r| pick(&all, &r)) == Some(i);
        let why = if o.bound && o.at.document.is_none() {
            NO_HASH
        } else {
            ALIKE
        };
        StatedDeadline {
            at: o.at.clone(),
            done: o.done,
            unnamed: (!found).then_some(why),
        }
    };
    all.iter().enumerate().map(of).collect()
}

/// Most deadlines a refusal lists.
const MAX_CANDIDATES: usize = 8;

const DONE: &str = "the paper marks that deadline as done already, so nothing is left to settle";

/// The open deadline `given` names: `<sheet or file>` where the paper has
/// only one, else with ` | <date>`, and with ` | <words of it>`, ` | subject:
/// <subject>` and ` | action: <action>` where it has several on that date.
/// Refused, with the open ones that come closest, when it names none or
/// several. Deadlines marked done may be what is meant: words that are
/// exactly those of a row name no other row, and without words a done row
/// refuses the open one: "paid" may mean the rent of last month.
/// A pure decision on the strings.
pub fn named_deadline(stated: &[StatedDeadline], given: &str) -> Result<DeadlineRef, String> {
    let given = given.trim();
    let mut p = given.split(" | ").map(str::trim);
    let place = p.next().unwrap_or_default().replace('\\', "/");
    let date = p.next();
    let mut rest: Vec<&str> = p.collect();
    let [subject, action, document] = labelled(&mut rest, 0);
    let text = part(&rest.join(" | "));
    let what = words(&text);
    let refuse = |why: &str, of: &[&StatedDeadline]| {
        let wanted = words(given);
        let open = of.iter().filter(|o| !o.done);
        let mut near: Vec<String> = open.map(|o| o.at.to_string()).collect();
        near.sort_by_key(|o| std::cmp::Reverse(words(o).intersection(&wanted).count()));
        let more = near.len().saturating_sub(MAX_CANDIDATES);
        let mut s = format!("settles `{}`: {why}; open deadlines: ", one_line(given));
        let shown: Vec<String> = near
            .iter()
            .take(MAX_CANDIDATES)
            .map(|o| format!("`{o}`"))
            .collect();
        s.push_str(if shown.is_empty() { "none" } else { "" });
        s.push_str(&shown.join(", "));
        if more > 0 {
            s.push_str(&format!(", ... {more} more (deadlines lists them)"));
        }
        s
    };
    let paper: Vec<&StatedDeadline> = stated.iter().filter(|o| o.at.place == place).collect();
    if paper.is_empty() {
        let all: Vec<&StatedDeadline> = stated.iter().collect();
        return Err(refuse("no open deadline of such a sheet or file", &all));
    }
    let mut on = paper.clone();
    if let Some(date) = date {
        let Some(date) = parse_iso_date(date) else {
            return Err(refuse("the date is not YYYY-MM-DD", &paper));
        };
        on.retain(|o| o.at.date == date);
    }
    if on.is_empty() {
        return Err(refuse("no open deadline on that date there", &paper));
    }
    let labels = |o: &&&StatedDeadline| {
        let is = |given: &Option<String>, own: &Option<String>| given.is_none() || given == own;
        let own = o.at.action.as_deref().unwrap_or(NONE);
        is(&subject, &o.at.subject)
            && action.as_ref().is_none_or(|a| same_words(a, own))
            && is(&document, &o.at.document)
    };
    let fit: Vec<&StatedDeadline> = on.iter().filter(labels).copied().collect();
    if fit.is_empty() {
        let why = "no open deadline with that subject, action or document there";
        return Err(refuse(why, &on));
    }
    let named = |one: &StatedDeadline| match (one.done, one.unnamed) {
        (true, _) => Err(refuse(DONE, &paper)),
        (false, Some(why)) => Err(refuse(why, &on)),
        (false, None) => Ok(one.at.clone()),
    };
    let having = |f: &dyn Fn(&StatedDeadline) -> bool| -> Vec<&StatedDeadline> {
        fit.iter().filter(|o| f(o)).copied().collect()
    };
    let hit = if text.is_empty() {
        let open = having(&|o| !o.done);
        // One alike in date too has its own refusal.
        let other = |one: &StatedDeadline| fit.iter().any(|o| o.done && !one.at.says(&o.at));
        if open.len() == 1 && other(open[0]) {
            let why = "the paper has others there marked done, which may be the one meant: add the date and words";
            return Err(refuse(why, &on));
        }
        if open.is_empty() { fit.clone() } else { open }
    } else {
        let exact = having(&|o| same_words(&o.at.what, &text));
        // A whole reference is a row as it was written, not a word of one.
        let whole = subject.is_some() && action.is_some();
        if exact.is_empty() && !whole && !what.is_empty() {
            having(&|o| what.is_subset(&words(&o.at.what)))
        } else {
            exact
        }
    };
    match hit.as_slice() {
        [] => Err(refuse("no open deadline with those words there", &on)),
        [one] => named(one),
        all if all.iter().all(|o| o.done) => Err(refuse(DONE, &paper)),
        [first, others @ ..] => {
            // Written exactly so, when that leaves one.
            let exact = |o: &&&StatedDeadline| {
                o.at.what == text && (action.is_none() || o.at.action == action)
            };
            let exact: Vec<_> = hit.iter().filter(exact).collect();
            if let [one] = exact.as_slice()
                && one.unnamed.is_none()
            {
                return named(one);
            }
            let alike = |o: &&StatedDeadline| o.at.is_one_with(&first.at);
            let why = hit.iter().find_map(|o| o.unnamed);
            Err(match why {
                Some(why) if others.iter().all(alike) => refuse(why, &on),
                _ => refuse(
                    "more than one deadline fits (those marked done count): add its date, words, subject and action",
                    &on,
                ),
            })
        }
    }
}

/// What the person's words close, and which of them close nothing by now
/// although their paper has an open deadline on that day.
struct Outcome {
    closed: Vec<Closed>,
    lapsed: Vec<Closed>,
}

/// The sheet that holds the document `r` names, when it was filed since, by
/// hash: the one deadline there that says the same. `raw` is what the papers
/// state, `row` the one of them that `r` names.
fn filed(
    all: &[Stated],
    raw: &[Stated],
    row: Option<usize>,
    index: &IndexBase,
    r: &DeadlineRef,
) -> Option<usize> {
    if row.is_none() && raw.iter().any(|o| o.fits(r)) {
        return None;
    }
    // Two sheets may hold one scan with two papers in it: only a file is
    // looked for on a sheet, never a sheet on another one.
    let entry = index.get(&r.place);
    if entry.is_none() && !r.place.contains('/') {
        return None;
    }
    let entry = entry.and_then(|e| e.sha256.as_deref());
    let hash = r.document.clone().or_else(|| entry.map(mark))?;
    let named = row.map_or(r, |n| &raw[n].at);
    // An action only one of the two gives says nothing against it, unless
    // the file has another row that it could tell apart.
    let any_action = DeadlineRef {
        action: None,
        ..named.clone()
    };
    let rows = raw.iter().filter(|o| o.at.place == r.place);
    let alone = row.is_some() && rows.filter(|o| o.at.says(&any_action)).count() == 1;
    let none = |x: &DeadlineRef| x.action.as_deref() == Some(NONE);
    let fits = |o: &Stated| {
        o.sheet
            && o.at.place != r.place
            && o.documents.contains(&hash)
            && row.is_none_or(|n| !contradict(&raw[n], o))
            && (o.at.says(named) || alone && (none(&o.at) || none(named)) && o.at.says(&any_action))
    };
    let mut found = (0..all.len()).filter(|i| fits(&all[*i]));
    found.next().filter(|_| found.next().is_none())
}

/// Every open deadline that one of `said` settles ([`pick`]), on the sheet
/// when its file was filed since ([`filed`]), and the same deadline where
/// another paper states it ([`one_matter`]). A line that fits several papers which
/// are not one matter (two invoices due on one day) stays open unless it is
/// named itself. `index` is the index as read: an entry's rows that its
/// sheet repeats still count when a reference is matched.
fn closed(fb: &FactBase, index: &Arc<IndexBase>, said: &[(DeadlineRef, String)]) -> Outcome {
    let raw = stated(fb, index);
    let all = stated(fb, &Arc::clone(index).with_filed(fb));
    let mut by: Vec<Option<&str>> = vec![None; all.len()];
    let mut idle = Vec::new();
    for (r, how) in said {
        let row = pick(&raw, r);
        let on_sheet = filed(&all, &raw, row, index, r);
        if row.is_none() && on_sheet.is_none() {
            idle.push((r, how));
        }
        for (i, by) in by.iter_mut().enumerate() {
            if Some(i) == on_sheet || row.is_some_and(|n| all[i].at == raw[n].at) {
                by.get_or_insert(how);
            }
        }
    }
    // One matter: every paper that fits either of the two fits all others.
    let twins = |n: usize, t: usize| {
        let fits = |i: usize| one_matter(&all[n], &all[i]) || i == n;
        let either = |i: &usize| fits(*i) || *i == t || one_matter(&all[t], &all[*i]);
        let papers: Vec<usize> = (0..all.len()).filter(either).collect();
        let one = |a: usize, b: usize| a == b || one_matter(&all[a], &all[b]);
        papers.iter().all(|a| papers.iter().all(|b| one(*a, *b)))
    };
    let named: Vec<(usize, &str)> = (0..all.len()).filter_map(|i| Some((i, by[i]?))).collect();
    let how = |i: usize| {
        by[i].or_else(|| {
            let mut of = named
                .iter()
                .filter(|(n, _)| all[*n].at.date == all[i].at.date);
            of.find(|(n, _)| twins(*n, i)).map(|(_, how)| *how)
        })
    };
    let (mut closed, mut open) = (Vec::new(), Vec::new());
    for i in (0..all.len()).filter(|i| !all[*i].done) {
        match how(i) {
            Some(how) => closed.push(Closed {
                deadline: all[i].at.clone(),
                by: how.to_string(),
            }),
            None => open.push(&all[i].at),
        }
    }
    let near = |r: &DeadlineRef| open.iter().any(|o| o.place == r.place && o.date == r.date);
    let lapsed = idle.into_iter().filter(|(r, _)| near(r));
    let lapsed = lapsed.map(|(r, how)| Closed {
        deadline: r.clone(),
        by: how.clone(),
    });
    Outcome {
        lapsed: lapsed.collect(),
        closed,
    }
}

impl Closed {
    /// Whether this is `d` as `place` states it, read from one of `documents`.
    fn is(
        &self,
        place: &str,
        d: &crate::Deadline,
        subject: Option<&str>,
        documents: &[String],
    ) -> bool {
        let document = self.deadline.document.clone();
        document.as_ref().is_none_or(|x| documents.contains(x))
            && self.deadline
                == DeadlineRef {
                    document,
                    ..DeadlineRef::of(place, d, subject)
                }
    }
}

impl FactBase {
    /// The base with every deadline that `said` settles read as done, on
    /// sheets here and in the index with [`IndexBase::with_closed`]. `said`
    /// is each deadline with the words that settle it.
    pub fn with_settled(mut self, index: Arc<IndexBase>, said: &[(DeadlineRef, String)]) -> Self {
        if said.is_empty() {
            return self;
        }
        let Outcome { closed, lapsed } = closed(&self, &index, said);
        let documents: Vec<_> = self.sheets.iter().map(|s| documents_of(&self, s)).collect();
        for (s, documents) in self.sheets.iter_mut().zip(&documents) {
            for d in s.deadlines.iter_mut() {
                d.done |= closed
                    .iter()
                    .any(|c| c.is(&s.id, d, Some(&s.subject), documents));
            }
        }
        self.closed = closed;
        self.lapsed = lapsed;
        self
    }

    /// The deadlines [`FactBase::with_settled`] closed, on sheets and entries.
    pub fn closed(&self) -> &[Closed] {
        &self.closed
    }

    /// What was said to be settled and closes nothing by now, although its
    /// paper has an open deadline on that day: the paper holds another
    /// document, or words the deadline otherwise.
    pub fn lapsed(&self) -> &[Closed] {
        &self.lapsed
    }
}

impl IndexBase {
    /// The index with the deadlines of `closed` read as done.
    pub fn with_closed(self: Arc<Self>, closed: &[Closed]) -> Arc<Self> {
        if !closed.iter().any(|c| self.get(&c.deadline.place).is_some()) {
            return self;
        }
        let mut base = Self::clone(&self);
        for e in &mut base.entries {
            let documents: Vec<String> = e.sha256.iter().map(|h| mark(h)).collect();
            for d in &mut e.deadlines {
                let is = |c: &Closed| c.is(&e.path, &d.deadline, d.subject.as_deref(), &documents);
                d.deadline.done |= closed.iter().any(is);
            }
        }
        Arc::new(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> DeadlineRef {
        DeadlineRef::parse(s).unwrap()
    }

    #[test]
    fn a_reference_is_written_and_read_back() {
        let whole = "a/b c.pdf | 2027-01-15 | Invoice due | subject: praxis | action: Pay 80 EUR";
        let x = r(&format!("{whole} | document: 00ff"));
        assert_eq!(
            (x.place.as_str(), x.what.as_str()),
            ("a/b c.pdf", "Invoice due")
        );
        assert_eq!(x.subject.as_deref(), Some("praxis"));
        assert_eq!(x.action.as_deref(), Some("Pay 80 EUR"));
        assert_eq!(x.document.as_deref(), Some("00ff"));
        assert_eq!(x.to_string(), whole);
        assert_eq!(r(&x.stored()), x);
        // The form before it: the words may hold the separator.
        let old = r("a | 2027-01-15 | Invoice due | second");
        assert_eq!(old.what, "Invoice due | second");
        assert_eq!(
            (&old.subject, &old.action, &old.document),
            (&None, &None, &None)
        );
        assert_eq!(r("a | 2027-01-15 | subject: x").what, "subject: x");
        for bad in ["a", "a | 2027-01-15", "a | soon | b"] {
            assert_eq!(DeadlineRef::parse(bad), None, "{bad}");
        }
        // What a paper says never reads as another subject or line.
        let d = crate::Deadline {
            date: parse_iso_date("2027-01-15").unwrap(),
            what: "Due | subject: other\nx".into(),
            action: Some("Pay | document: 11".into()),
            done: false,
        };
        let x = DeadlineRef::of("a", &d, None);
        assert_eq!(r(&x.stored()), x);
        assert_eq!(x.subject.as_deref(), Some("none"));
        assert_eq!(x.action.as_deref(), Some("Pay / document: 11"));
        assert!(!x.stored().contains('\n'));
        // One deadline, whatever one of the two does not say.
        let named = r("a | 2027-01-15 | due invoice | subject: praxis | action: none");
        assert!(named.is_one_with(&r("a | 2027-01-15 | Invoice due")));
        for other in ["subject: b | action: none", "subject: praxis | action: Pay"] {
            let other = r(&format!("a | 2027-01-15 | Invoice due | {other}"));
            assert!(!named.is_one_with(&other), "{other}");
        }
    }

    fn open(refs: &[&str]) -> Vec<StatedDeadline> {
        let at = refs.iter().map(|s| r(s));
        at.map(|at| StatedDeadline {
            at,
            done: false,
            unnamed: None,
        })
        .collect()
    }

    #[test]
    fn a_reference_names_one_deadline() {
        let open = open(&[
            "bill-1 | 2027-01-15 | Invoice 11 due",
            "bill-2 | 2027-01-15 | Invoice 12 due",
            "bill-2 | 2027-01-15 | Last day to object",
            "bill-2 | 2027-02-01 | Reminder fee",
            "auto/ledger.md | 2027-01-15 | Lease rate",
        ]);
        let named = |g: &str| named_deadline(&open, g).map(|d| d.what);
        assert_eq!(named("bill-1").unwrap(), "Invoice 11 due");
        assert_eq!(named("auto\\ledger.md | 2027-01-15").unwrap(), "Lease rate");
        assert_eq!(named("bill-2 | 2027-02-01").unwrap(), "Reminder fee");
        let object = "Last day to object";
        assert_eq!(named("bill-2 | 2027-01-15 | object").unwrap(), object);
        let whole = "bill-2 | 2027-01-15 | Invoice 12 due";
        assert_eq!(named(whole).unwrap(), "Invoice 12 due");
        // Neither guessed nor widened: refused, with what is open.
        let no = |g: &str| named(g).unwrap_err();
        assert!(no("bill-2").contains("more than one") && no("bill-2").contains("Reminder fee"));
        assert!(no("bill-2 | 2027-01-15").contains("more than one"));
        assert!(no("bill-2 | 2027-01-15").contains("`bill-2 | 2027-01-15 | Last day to object`"));
        assert!(!no("bill-2 | 2027-01-15").contains("bill-1"));
        assert!(no("bill-1 | 2027-01-16").contains("no open deadline on that date"));
        assert!(no("bill-1 | tomorrow").contains("YYYY-MM-DD"));
        assert!(no("bill-1 | 2027-01-15 | rent").contains("those words"));
        assert!(no("bill").contains("such a sheet"));
        assert!(no("").contains("such a sheet"));
        assert!(
            named_deadline(&[], "x")
                .unwrap_err()
                .ends_with("open deadlines: none")
        );
        let many = vec![open[0].clone(); 12];
        assert!(
            named_deadline(&many, "x")
                .unwrap_err()
                .contains("... 4 more")
        );
    }

    /// An index entry of `path` with `rows` as its deadlines.
    fn entry(path: &str, kind: &str, sha256: &str, rows: &str) -> crate::Entry {
        let sha256 = match sha256 {
            "" => String::new(),
            x => format!("sha256: {}\n", x.repeat(64)),
        };
        let text = format!(
            "---\npath: {path}\nkind: {kind}\ntitle: T\nsummary: S.\nsubjects: [dentist, insurance]\n{sha256}deadlines:\n{rows}---\n"
        );
        let at = crate::entry_location(path).unwrap();
        let read = crate::parse_entry(&text, Some(&at), &crate::Config::default());
        read.entry.unwrap()
    }

    fn row(subject: &str, more: &str) -> String {
        format!("  - {{date: 2027-03-01, what: Invoice due, subject: {subject}{more}}}\n")
    }

    /// Sheet `id` of the dentist read from a file with hash `sha256`.
    fn sheet(id: &str, kind: &str, sha256: &str, more: &str) -> Sheet {
        let original = match sha256 {
            "" => String::new(),
            x => format!(
                "originals:\n  - {{file: a/akten/{id}.pdf, sha256: {}}}\n",
                x.repeat(64)
            ),
        };
        let text = format!(
            "---\nid: {id}\ntitle: T\nvault: a\ntype: {kind}\nsubject: dentist\ncounterparty: C\ndoc_date: 2027-02-01\nsource: x\nstatus: open\nreviewed: false\n{original}deadlines:\n  - {{date: 2027-03-01, what: Invoice due{more}}}\n---\n"
        );
        let at = crate::Location {
            vault: "a",
            file_stem: id,
            rel_path: &format!("a/akten/{id}.md"),
        };
        crate::parse_sheet(&text, &at, &crate::Config::default())
            .sheet
            .unwrap()
    }

    /// The base with `said` settled: what it closed, as `<place>/<subject>/
    /// <action>`, and how many statements closed nothing by now.
    fn settle(
        sheets: Vec<Sheet>,
        entries: Vec<crate::Entry>,
        said: &[&str],
    ) -> (Vec<String>, usize) {
        let own = entries.iter().flat_map(|e| &e.deadlines);
        let own = own.filter(|d| d.deadline.done).count();
        let index = Arc::new(IndexBase::from_entries(entries));
        let said: Vec<_> = said.iter().map(|s| (r(s), "paid".to_string())).collect();
        let fb = FactBase::from_sheets(sheets, vec![]).with_settled(Arc::clone(&index), &said);
        let of = |place: &str, subject: Option<&str>, d: &crate::Deadline| {
            let or = |x: Option<&str>| x.unwrap_or("none").to_string();
            format!("{place}/{}/{}", or(subject), or(d.action.as_deref()))
        };
        let mut read = Vec::new();
        for s in fb.sheets() {
            let done = s.deadlines.iter().filter(|d| d.done);
            read.extend(done.map(|d| of(&s.id, Some(&s.subject), d)));
        }
        let index = index.with_filed(&fb).with_closed(fb.closed());
        for e in index.entries() {
            let done = e.deadlines.iter().filter(|d| d.deadline.done);
            read.extend(done.map(|d| of(&e.path, d.subject.as_deref(), &d.deadline)));
        }
        assert_eq!(read.len(), fb.closed().len() + own, "{read:?}");
        (read, fb.lapsed().len())
    }

    /// What `given` is kept as.
    fn kept(sheets: &[Sheet], entries: &[crate::Entry], given: &str) -> Result<String, String> {
        let fb = FactBase::from_sheets(sheets.to_vec(), vec![]);
        let index = IndexBase::from_entries(entries.to_vec());
        named_deadline(&stated_deadlines(&fb, &index), given).map(|d| d.stored())
    }

    const LEDGER: &str = "a/ledger.md";

    fn ledger(sha256: &str, rows: &str) -> crate::Entry {
        entry(LEDGER, "ledger", sha256, rows)
    }

    /// Two rows of one ledger, the same day and words, two payees; and what
    /// the short form, which was the stored one, closes of them.
    #[test]
    fn a_reference_that_fits_two_rows_closes_neither() {
        let old = "a/ledger.md | 2027-03-01 | Invoice due";
        let one = row("dentist", "");
        let two = one.clone() + &row("insurance", "");
        assert_eq!(settle(vec![], vec![ledger("a", &two)], &[old]), (vec![], 1));
        // Where it fits one it still closes that.
        let (closed, _) = settle(vec![], vec![ledger("a", &one)], &[old]);
        assert_eq!(closed, ["a/ledger.md/dentist/none"]);
    }

    #[test]
    fn subject_and_action_tell_rows_apart_and_an_edit_changes_nothing() {
        let rows = row("dentist", "")
            + &row("insurance", "")
            + &row("insurance", ", action: Object")
            + &row("insurance", ", action: Pay");
        let entries = [ledger("a", &rows)];
        let no = kept(&[], &entries, LEDGER).unwrap_err();
        assert!(no.contains("more than one"), "{no}");
        assert!(no.contains("subject: dentist | action: none`"), "{no}");
        assert!(no.contains("subject: insurance | action: Object`"), "{no}");
        for (labels, want) in [
            ("subject: dentist", "dentist/none"),
            ("subject: insurance | action: none", "insurance/none"),
            ("action: object", "insurance/Object"),
            (
                "Invoice due | action: Pay | subject: insurance",
                "insurance/Pay",
            ),
        ] {
            let k = kept(&[], &entries, &format!("{LEDGER} | 2027-03-01 | {labels}")).unwrap();
            // Edited since: another hash, more rows, another order.
            let more = row("garage", "") + &rows;
            for now in [&rows, &more] {
                let (closed, idle) = settle(vec![], vec![ledger("b", now)], &[&k]);
                assert_eq!(closed, [format!("{LEDGER}/{want}")]);
                assert_eq!(idle, 0);
            }
            // The row is gone: the others are not taken for it.
            let line = |l: &&str| !(l.contains("dentist") && want == "dentist/none");
            let left: String = rows
                .lines()
                .filter(line)
                .map(|l| format!("{l}\n"))
                .collect();
            if left != rows {
                assert_eq!(settle(vec![], vec![ledger("b", &left)], &[&k]), (vec![], 1));
            }
        }
        let no = kept(
            &[],
            &entries,
            &format!("{LEDGER} | 2027-03-01 | subject: rent"),
        );
        assert!(no.unwrap_err().contains("with that subject"));
    }

    #[test]
    fn rows_alike_in_everything_cannot_be_named() {
        for more in ["", ", done: true"] {
            let two = row("dentist", "") + &row("dentist", more);
            let no = kept(&[], &[ledger("a", &two)], LEDGER).unwrap_err();
            assert!(no.contains("give each its own words"), "{no}");
            let whole =
                format!("{LEDGER} | 2027-03-01 | Invoice due | subject: dentist | action: none");
            assert_eq!(
                settle(vec![], vec![ledger("a", &two)], &[&whole]).0.len(),
                usize::from(!more.is_empty())
            );
        }
    }

    #[test]
    fn another_document_in_the_place_inherits_nothing() {
        let bill = |sha: &str| entry("a/bill.pdf", "invoice", sha, &row("dentist", ""));
        let k = kept(&[], &[bill("a")], "a/bill.pdf").unwrap();
        assert!(k.ends_with(" | document: aaaaaaaaaaaaaaaa"), "{k}");
        assert_eq!(settle(vec![], vec![bill("a")], &[&k]).0.len(), 1);
        for now in ["b", ""] {
            assert_eq!(settle(vec![], vec![bill(now)], &[&k]), (vec![], 1), "{now}");
        }
        let no = kept(&[], &[bill("")], "a/bill.pdf").unwrap_err();
        assert!(no.contains("no hash"), "{no}");
        // A ledger's place that holds an invoice now.
        let was = kept(&[], &[ledger("a", &row("dentist", ""))], LEDGER).unwrap();
        let now = entry(LEDGER, "invoice", "b", &row("dentist", ""));
        assert_eq!(settle(vec![], vec![now], &[&was]), (vec![], 1));
        // A sheet, by its original; without one by its date and references.
        for (kind, was, now) in [
            ("invoice", "a", "b"),
            ("letter", "a", "b"),
            ("invoice", "", "b"),
        ] {
            let of = |sha| sheet("bill-1", kind, sha, "");
            let k = kept(&[of(was)], &[], "bill-1").unwrap();
            assert_eq!(settle(vec![of(was)], vec![], &[&k]).0.len(), 1);
            let closes = usize::from(was.is_empty());
            assert_eq!(
                settle(vec![of(now)], vec![], &[&k]).0.len(),
                closes,
                "{kind}"
            );
        }
        let mut other = sheet("bill-1", "invoice", "", "");
        let k = kept(&[other.clone()], &[], "bill-1").unwrap();
        other.refs.insert("invoice_number".into(), "RE-2".into());
        assert_eq!(settle(vec![other], vec![], &[&k]), (vec![], 1));
    }

    #[test]
    fn a_file_filed_since_is_closed_on_its_sheet_only() {
        let bill = |more: &str| entry("a/bill.pdf", "invoice", "a", &row("dentist", more));
        let k = kept(&[], &[bill("")], "a/bill.pdf").unwrap();
        let filed = |id: &str, more: &str| sheet(id, "invoice", "a", more);
        // The entry still there or gone.
        for entries in [vec![bill("")], vec![]] {
            let (closed, _) = settle(vec![filed("bill-1", "")], entries, &[&k]);
            assert!(
                closed.contains(&"bill-1/dentist/none".to_string()),
                "{closed:?}"
            );
        }
        let with = || vec![filed("bill-1", ", action: Pay")];
        assert!(
            settle(with(), vec![bill("")], &[&k])
                .0
                .contains(&"bill-1/dentist/Pay".into())
        );
        assert!(settle(with(), vec![], &[&k]).0.is_empty());
        // One scan, two bills: neither is taken for the other.
        let two = || vec![filed("bill-1", ""), filed("bill-2", "")];
        assert!(settle(two(), vec![], &[&k]).0.is_empty());
        let one = kept(&two(), &[], "bill-1").unwrap();
        assert_eq!(settle(two(), vec![], &[&one]).0, ["bill-1/dentist/none"]);
        // Another file at the path; the paper that was paid lies on a sheet.
        let other = entry("a/bill.pdf", "invoice", "b", &row("dentist", ""));
        let (closed, _) = settle(vec![filed("bill-1", "")], vec![other], &[&k]);
        assert_eq!(closed, ["bill-1/dentist/none"]);
    }

    #[test]
    fn another_paper_closes_with_it_only_for_the_same_subject_and_action() {
        let bill = || sheet("bill-1", "invoice", "a", ", action: Pay 80 EUR");
        let k = kept(&[bill()], &[], "bill-1").unwrap();
        for (rows, twin) in [
            (
                row("dentist", "") + &row("insurance", ""),
                Some("dentist/none"),
            ),
            (
                row("dentist", ", action: Pay 80 EUR"),
                Some("dentist/Pay 80 EUR"),
            ),
            (row("dentist", ", action: Pay 90 EUR"), None),
            (row("insurance", ""), None),
        ] {
            let (closed, _) = settle(vec![bill()], vec![ledger("a", &rows)], &[&k]);
            let mut want = vec!["bill-1/dentist/Pay 80 EUR".to_string()];
            want.extend(twin.map(|t| format!("{LEDGER}/{t}")));
            assert_eq!(closed, want);
        }
        // From the ledger's row to the sheet, never from the other row.
        let entries = || vec![ledger("a", &(row("dentist", "") + &row("insurance", "")))];
        for (subject, n) in [("dentist", 2), ("insurance", 1)] {
            let given = format!("{LEDGER} | 2027-03-01 | subject: {subject}");
            let k = kept(&[bill()], &entries(), &given).unwrap();
            assert_eq!(
                settle(vec![bill()], entries(), &[&k]).0.len(),
                n,
                "{subject}"
            );
        }
    }

    fn dated(date: &str, what: &str, more: &str) -> String {
        format!("  - {{date: {date}, what: {what}, subject: dentist{more}}}\n")
    }

    /// A deadline the paper marks done is what was meant, never a reason to
    /// take another one for it.
    #[test]
    fn a_done_deadline_is_never_swapped_for_an_open_one() {
        let day = "2027-03-01";
        let of = |rows: &[(&str, &str, bool)]| -> Vec<crate::Entry> {
            let done = |d: bool| if d { ", done: true" } else { "" };
            let rows = rows.iter().map(|(at, what, d)| dated(at, what, done(*d)));
            vec![ledger("a", &rows.collect::<String>())]
        };
        let name = |rows: &[crate::Entry], more: &str| kept(&[], rows, &format!("{LEDGER}{more}"));
        let rent = of(&[(day, "Rent due", true), (day, "Garage rent due", false)]);
        let labels = "subject: dentist | action: none";
        for more in [
            format!(" | {day} | Rent due | {labels}"),
            format!(" | {day} | due: rent"),
        ] {
            let no = name(&rent, &more).unwrap_err();
            assert!(no.contains("done already"), "{no}");
        }
        // Not seen by whoever gave only the file, the day or a word of both.
        for more in ["".into(), format!(" | {day}"), format!(" | {day} | rent")] {
            let no = name(&rent, &more).unwrap_err();
            assert!(no.contains("Garage rent due"), "{no}");
        }
        assert!(
            name(&rent, &format!(" | {day} | garage"))
                .unwrap()
                .contains("Garage")
        );
        let bill = of(&[
            (day, "Invoice due", true),
            ("2027-03-20", "Last day to object", false),
        ]);
        assert!(name(&bill, "").unwrap_err().contains("marked done"));
        assert!(
            name(&bill, &format!(" | {day}"))
                .unwrap_err()
                .contains("done already")
        );
        assert!(name(&bill, " | 2027-03-20").unwrap().contains("object"));
        // The same thing every month: which one is for the caller to say.
        let months = of(&[
            ("2027-01-01", "Rent due", true),
            ("2027-02-01", "Rent due", true),
            (day, "Rent due", false),
        ]);
        let no = name(&months, "").unwrap_err();
        assert!(no.contains("marked done") && no.contains(day), "{no}");
        let next = name(&months, &format!(" | {day}")).unwrap();
        assert!(next.contains(day));
        let last = name(&months, " | 2027-02-01").unwrap_err();
        assert!(last.contains("done already"), "{last}");
        // A whole reference whose row is gone is not a word of another one.
        let left = of(&[(day, "Garage rent due", false)]);
        assert!(name(&left, &format!(" | {day} | Rent due | {labels}")).is_err());
    }

    /// Sheet `id` with `refs` as (name, value) pairs.
    fn with_refs(id: &str, kind: &str, sha256: &str, refs: &[(&str, &str)]) -> Sheet {
        let mut s = sheet(id, kind, sha256, "");
        s.refs = refs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        s
    }

    #[test]
    fn two_papers_close_together_only_when_they_say_so() {
        let n = |sheets: &[Sheet], entries: &[crate::Entry]| {
            let k = kept(sheets, entries, &sheets[0].id).unwrap();
            settle(sheets.to_vec(), entries.to_vec(), &[&k]).0.len()
        };
        let one = [("invoice_number", "RE-1")];
        let two = [("invoice_number", "RE-2")];
        for (a, b) in [
            ("reminder", "reminder"),
            ("letter", "letter"),
            ("invoice", "reminder"),
        ] {
            let pair = |x: &[(&str, &str)], y: &[(&str, &str)], sha: &str| {
                n(
                    &[with_refs("p-1", a, "a", x), with_refs("p-2", b, sha, y)],
                    &[],
                )
            };
            assert_eq!(pair(&one, &two, "b"), 1, "{a} {b}");
            // Nothing says they are one matter: in doubt open, one scan or two.
            assert_eq!(pair(&one, &[], "b"), 1);
            assert_eq!(pair(&[], &[], "b"), 1);
            assert_eq!(pair(&[], &[], "a"), 1);
            let contract = [("contract_number", "C-1")];
            assert_eq!(pair(&contract, &contract, "b"), 1);
            // The reminder of that invoice, unless something contradicts.
            assert_eq!(pair(&one, &[("Rechnungsnummer", "re 1")], "b"), 2);
            let customer = |x| [one[0], ("customer_number", x)];
            assert_eq!(pair(&customer("7"), &customer("8"), "b"), 1);
        }
        // An index entry: a ledger repeats a sheet, another paper does not.
        let bill = || with_refs("p-1", "invoice", "a", &one);
        let e = |kind: &str, sha: &str| entry("a/x.pdf", kind, sha, &row("dentist", ""));
        assert_eq!(n(&[bill()], &[e("ledger", "c")]), 2);
        assert_eq!(n(&[bill()], &[e("reminder", "c")]), 1);
        assert_eq!(n(&[bill()], &[e("letter", "a")]), 2);
        // A total or a number that contradicts.
        let mut paid = bill();
        let fact = |key: &str, value: crate::Value| crate::Fact {
            key: key.into(),
            value,
            unit: None,
            level: crate::Level::Document,
            note: None,
            scope: None,
        };
        let total = crate::Value::Number("80.50".parse().unwrap());
        paid.facts = vec![fact("invoice_total", total)];
        for (action, want) in [
            ("Pay 80.50 EUR within 14 days", 2),
            ("Pay 80 EUR", 1),
            ("Pay 1.080,50", 1),
        ] {
            let rows = row("dentist", &format!(", action: \"{action}\""));
            assert_eq!(n(&[paid.clone()], &[ledger("c", &rows)]), want, "{action}");
        }
        for (number, want) in [("RE-1", 2), ("RE-2", 1)] {
            let mut l = ledger("c", &row("dentist", ""));
            l.facts = vec![crate::EntryFact {
                fact: fact("invoice_number", crate::Value::Text(number.into())),
                subject: Some("dentist".into()),
                location: None,
            }];
            assert_eq!(
                n(&[paid.clone()], std::slice::from_ref(&l)),
                want,
                "{number}"
            );
            // One scan of several papers, of which another one was filed.
            l.path = "a/x.pdf".into();
            l.kind = "letter".into();
            l.sha256 = Some("a".repeat(64));
            let k = kept(&[], std::slice::from_ref(&l), "a/x.pdf").unwrap();
            let closed = settle(vec![paid.clone()], vec![l], &[&k]).0;
            assert_eq!(closed.len(), want, "{number}: {closed:?}");
        }
    }
}
