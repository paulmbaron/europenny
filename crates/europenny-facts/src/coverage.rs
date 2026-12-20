//! Reading coverage: how much of its source a sheet or an index entry rests
//! on (docs/COVERAGE.md, "Reading coverage"). An answer carries the extent of
//! what it rests on, so a sheet read one page of five is never answered like
//! a sheet read in full.
//!
//! ```yaml
//! read:
//!   extent: full            # full, partial, pointer (not read for content)
//!   parts: "pages 1-10 of 15"   # required for partial: what was read
//!   deadlines: checked      # checked, not_checked
//!   more: false             # optional; required at the entry limits
//! ```
//!
//! Stored sheets are never rewritten: a sheet without `read` is interpreted
//! from its `pages_seen` (see [`Coverage::from_pages_seen`]), else it has no
//! reading record. A folder entry without `read` is a pointer for the files
//! it covers.

use std::fmt;

use serde::Serialize;

use crate::parse::{Ctx, get, has_control_chars, text_of};
use crate::yaml::{Node, Resolved};

/// How much of the source was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Extent {
    /// Every part of the source was read.
    Full,
    /// Only the parts named in `parts` were read.
    Partial,
    /// Not read for content: the record only points to the file.
    Pointer,
}

impl Extent {
    /// Case-insensitive.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "full" => Some(Extent::Full),
            "partial" => Some(Extent::Partial),
            "pointer" => Some(Extent::Pointer),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Extent::Full => "full",
            Extent::Partial => "partial",
            Extent::Pointer => "pointer",
        }
    }
}

impl fmt::Display for Extent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether the source was read for dates and deadlines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeadlineCheck {
    Checked,
    NotChecked,
}

impl DeadlineCheck {
    /// Case-insensitive; `not checked` and `not-checked` are read too.
    pub fn parse(s: &str) -> Option<Self> {
        match s
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-'], "_")
            .as_str()
        {
            "checked" => Some(DeadlineCheck::Checked),
            "not_checked" => Some(DeadlineCheck::NotChecked),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DeadlineCheck::Checked => "checked",
            DeadlineCheck::NotChecked => "not_checked",
        }
    }
}

/// The `read` field as written in a sheet or an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadRecord {
    pub extent: Extent,
    /// What was read; required for `partial`.
    pub parts: Option<String>,
    pub deadlines: DeadlineCheck,
    /// Whether the source holds more facts or deadlines than the record
    /// lists; required at the limits of an index entry.
    pub more: Option<bool>,
}

/// Where a [`Coverage`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReadFrom {
    /// The `read` field.
    Field,
    /// A stored sheet's `pages_seen`, interpreted.
    PagesSeen,
    /// A folder entry without `read`: a pointer for the files it covers.
    FolderDefault,
    /// Neither `read` nor `pages_seen`: nothing says how much was read.
    NotRecorded,
}

/// How much of its source a sheet or an entry rests on, as read from its
/// record. `extent` is `None` only when nothing records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Coverage {
    pub extent: Option<Extent>,
    pub parts: Option<String>,
    pub deadlines: Option<DeadlineCheck>,
    pub more: Option<bool>,
    /// True when the record may list fewer facts or deadlines than its
    /// source holds: `more: true`, or an entry at a limit without `more`.
    pub may_hold_more: bool,
    pub from: ReadFrom,
}

/// Why the deadlines of one record are not known to be complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeadlineGap {
    /// Read in part, or more exist than are listed.
    Partial,
    /// Not read for content, or a folder entry (never complete).
    Pointer,
    /// Read, but not for dates and deadlines.
    NotChecked,
    /// No record says how much was read.
    NotRecorded,
}

/// Why the content of one record is not known to be complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ContentGap {
    Partial,
    Pointer,
    NotRecorded,
}

impl Coverage {
    /// The coverage a `read` field gives.
    pub fn from_record(r: &ReadRecord) -> Self {
        Coverage {
            extent: Some(r.extent),
            parts: r.parts.clone(),
            deadlines: Some(r.deadlines),
            more: r.more,
            may_hold_more: r.more == Some(true),
            from: ReadFrom::Field,
        }
    }

    /// Nothing records how much was read.
    pub fn not_recorded() -> Self {
        Coverage {
            extent: None,
            parts: None,
            deadlines: None,
            more: None,
            may_hold_more: false,
            from: ReadFrom::NotRecorded,
        }
    }

    /// A stored sheet's `pages_seen`, read as `read` by the rule of
    /// [`PageClaim`]:
    /// - the whole text is an all-phrase (`all`, `both pages`, `all 4 pages`,
    ///   `alle Seiten`, `vollständig`), or a plain page list covering 1 to a
    ///   stated total (`pages 1-2 of 2`): `full`, deadlines `checked`;
    /// - anything else (`page 1 of 2`, `Seite 1 von 2`, `not all pages`,
    ///   `pages 1-3, all I could read`, `front page`): `partial` with the
    ///   text as `parts`, deadlines `not_checked`, since what was not read
    ///   may hold dates;
    /// - an empty text: no reading record.
    pub fn from_pages_seen(text: &str) -> Self {
        let t = text.trim();
        if t.is_empty() {
            return Coverage::not_recorded();
        }
        let claim = PageClaim::parse(t);
        let full = claim.is_full();
        Coverage {
            extent: Some(if full { Extent::Full } else { Extent::Partial }),
            parts: Some(t.to_string()),
            deadlines: Some(if full {
                DeadlineCheck::Checked
            } else {
                DeadlineCheck::NotChecked
            }),
            more: None,
            may_hold_more: false,
            from: ReadFrom::PagesSeen,
        }
    }

    /// A folder entry without `read`: a pointer for the files it covers.
    pub fn folder_default() -> Self {
        Coverage {
            extent: Some(Extent::Pointer),
            parts: None,
            deadlines: Some(DeadlineCheck::NotChecked),
            more: None,
            may_hold_more: false,
            from: ReadFrom::FolderDefault,
        }
    }

    /// Why the content is not known to be complete; `None` when it was read
    /// in full and nothing more is said to exist.
    pub fn content_gap(&self) -> Option<ContentGap> {
        match self.extent {
            None => Some(ContentGap::NotRecorded),
            Some(Extent::Pointer) => Some(ContentGap::Pointer),
            Some(Extent::Partial) => Some(ContentGap::Partial),
            Some(Extent::Full) if self.may_hold_more => Some(ContentGap::Partial),
            Some(Extent::Full) => None,
        }
    }

    /// Why the deadlines are not known to be complete; `None` when the
    /// source was read in full for its deadlines. A folder entry's deadlines
    /// are never taken as complete (`folder`).
    pub fn deadline_gap(&self, folder: bool) -> Option<DeadlineGap> {
        if folder {
            return Some(DeadlineGap::Pointer);
        }
        match self.extent {
            None => Some(DeadlineGap::NotRecorded),
            Some(Extent::Pointer) => Some(DeadlineGap::Pointer),
            Some(Extent::Partial) => Some(DeadlineGap::Partial),
            Some(Extent::Full) if self.may_hold_more => Some(DeadlineGap::Partial),
            Some(Extent::Full) if self.deadlines != Some(DeadlineCheck::Checked) => {
                Some(DeadlineGap::NotChecked)
            }
            Some(Extent::Full) => None,
        }
    }

    /// One phrase: `read in full`, `read in part (pages 1-3 of 5)`,
    /// `not read for content`, `no reading record`, then `; deadlines not
    /// checked`, `; more in the file than listed` and, for `more: false`,
    /// `; the reader states there are no more` where they apply.
    pub fn describe(&self) -> String {
        let parts = self
            .parts
            .as_deref()
            .map(|p| format!(" ({})", crate::report::one_line(p)))
            .unwrap_or_default();
        let mut s = match self.extent {
            None => "no reading record".to_string(),
            Some(Extent::Full) => "read in full".to_string(),
            Some(Extent::Partial) => format!("read in part{parts}"),
            Some(Extent::Pointer) => "not read for content".to_string(),
        };
        if self.extent == Some(Extent::Full) && self.deadlines == Some(DeadlineCheck::NotChecked) {
            s.push_str("; deadlines not checked");
        }
        if self.may_hold_more {
            s.push_str("; more in the file than listed");
        } else if self.more == Some(false) {
            // Not something the tool can check: said as the reader's word.
            s.push_str("; the reader states there are no more");
        }
        s
    }
}

/// The spelled-out field a draft without `read` is refused with.
pub const READ_FIELD_HELP: &str = "read: {extent: full | partial | pointer, parts: \"pages 1-3 of 5\" (what you read; required for partial), deadlines: checked | not_checked}";

/// The fields of `read`.
const READ_FIELDS: &[&str] = &["extent", "parts", "deadlines", "more"];

/// Parse the optional `read` field of a sheet or entry header. A bad field
/// is an error naming the form; the record is then `None`.
pub(crate) fn parse_read(cx: &mut Ctx<'_>, map: &[(String, Node)]) -> Option<ReadRecord> {
    let node = get(map, "read")?;
    let Node::Map(m) = node else {
        if !matches!(node.resolve(), Some(Resolved::Null)) {
            cx.err(
                None,
                format!("field `read` must be a map: {READ_FIELD_HELP}"),
            );
        }
        return None;
    };
    cx.duplicates(m, "read");
    cx.unknown_fields(m, READ_FIELDS, "read", false);
    let extent_text = get(m, "extent").and_then(text_of);
    let extent = extent_text.as_deref().and_then(Extent::parse);
    let mut ok = true;
    if extent.is_none() {
        ok = false;
        cx.err(
            None,
            match extent_text {
                None => format!("`read` needs `extent`: {READ_FIELD_HELP}"),
                Some(t) => format!(
                    "read.extent `{}` is not full, partial or pointer",
                    t.escape_debug()
                ),
            },
        );
    }
    let parts = get(m, "parts")
        .and_then(text_of)
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    if let Some(p) = &parts
        && has_control_chars(p)
    {
        cx.err(
            None,
            "read.parts contains a line break, tab or control character; write it on one line",
        );
    }
    if extent == Some(Extent::Partial) && parts.is_none() {
        ok = false;
        cx.err(
            None,
            "read.extent is partial but `parts` is missing: say what was read, for example parts: \"pages 1-3 of 5\"",
        );
    }
    let deadlines_text = get(m, "deadlines").and_then(text_of);
    let deadlines = deadlines_text.as_deref().and_then(DeadlineCheck::parse);
    if deadlines.is_none() {
        ok = false;
        cx.err(
            None,
            match deadlines_text {
                None => format!(
                    "`read` needs `deadlines`: checked when you read the source for dates and deadlines, else not_checked ({READ_FIELD_HELP})"
                ),
                Some(t) => format!(
                    "read.deadlines `{}` is not checked or not_checked",
                    t.escape_debug()
                ),
            },
        );
    }
    if extent == Some(Extent::Pointer) && deadlines == Some(DeadlineCheck::Checked) {
        ok = false;
        cx.err(
            None,
            "read.extent is pointer (not read for content), so its deadlines cannot be checked: write deadlines: not_checked",
        );
    }
    let more = match get(m, "more").map(|n| (n, n.resolve())) {
        None | Some((_, Some(Resolved::Null))) => None,
        Some((_, Some(Resolved::Bool(b)))) => Some(b),
        Some(_) => {
            cx.err(None, "read.more must be true or false");
            None
        }
    };
    match (ok, extent, deadlines) {
        (true, Some(extent), Some(deadlines)) => Some(ReadRecord {
            extent,
            parts,
            deadlines,
            more,
        }),
        _ => None,
    }
}

/// Words that open a phrase saying every page was read, English and German.
const ALL_WORDS: [&str; 12] = [
    "all",
    "both",
    "every",
    "whole",
    "complete",
    "full",
    "alle",
    "beide",
    "vollständig",
    "vollstaendig",
    "komplett",
    "ganz",
];
/// Words that may follow the opening word of an all-phrase.
const ALL_PHRASE_REST: [&str; 8] = [
    "page", "pages", "seite", "seiten", "side", "sides", "read", "gelesen",
];
/// Page nouns after which `both` means two pages.
const PAGE_NOUNS: [&str; 4] = ["page", "pages", "seite", "seiten"];
/// The only words a plain page list may hold besides numbers.
const PAGE_LIST_WORDS: [&str; 16] = [
    "page", "pages", "p", "pp", "seite", "seiten", "s", "of", "von", "/", "-", "to", "bis", "and",
    "und", "pdf",
];
/// Ranges longer than this are not expanded (a claim, not a page list).
const MAX_PAGE: u32 = 100_000;

/// What a `parts` or `pages_seen` text says about pages: which were seen
/// and how many the document has. Read by rule, never guessed: a text that
/// names no pages gives nothing. The rule (docs/SCHEMA.md, "Reading
/// record"):
/// - the whole text, trimmed and lowercased, is an all-phrase: an opening
///   word (all, both, every, whole, complete, full; alle, beide,
///   vollständig, komplett, ganz), then only page nouns (page, pages,
///   seite, seiten, side, sides), `read` or `gelesen`, and at most one
///   number right after the opening word, the total (`all 4 pages`, `alle
///   4 Seiten`). Any other word (a negation, `other`, a page number) and it
///   is no all-phrase;
/// - otherwise pages are read as numbers, ranges (`1-3`, `1 to 3`, `1 bis
///   3`) and lists; `N of M`, `N von M`, `N/M` and `Seite N von M` are page
///   N of a document of M pages, never pages N and M;
/// - a page list states every page only when it holds no other words than
///   page nouns, `of`, `von`, `/`, `to`, `bis`, `and`, `und` and covers 1
///   to a stated total.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PageClaim {
    /// The whole text is an all-phrase.
    pub all: bool,
    /// Page ranges named, inclusive, merged and sorted.
    pub ranges: Vec<(u32, u32)>,
    /// A count of pages read without page numbers (`3 pages`).
    pub count: Option<u32>,
    /// The number of pages the document has, as the text states it
    /// (`of 15`, `von 2`, `/2`, `all 4 pages`, `both pages`).
    pub total: Option<u32>,
    /// The text names pages and nothing else (see the rule).
    pub plain: bool,
}

impl PageClaim {
    /// Read a `parts` or `pages_seen` text by the rule of the type.
    pub fn parse(text: &str) -> Self {
        let norm: String = text
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| match c {
                '-' | '\u{2013}' | '\u{2014}' => " - ".to_string(),
                '/' => " / ".to_string(),
                c if c.is_alphanumeric() => c.to_string(),
                _ => " ".to_string(),
            })
            .collect();
        let toks: Vec<&str> = norm.split_whitespace().collect();
        let num = |t: &str| t.parse::<u32>().ok().filter(|n| *n > 0 && *n <= MAX_PAGE);
        if let Some(c) = Self::all_phrase(&toks, &num) {
            return c;
        }
        let mut out = PageClaim {
            plain: !toks.is_empty(),
            ..PageClaim::default()
        };
        let mut i = 0;
        while i < toks.len() {
            let t = toks[i];
            if matches!(t, "of" | "von" | "/")
                && let Some(n) = toks.get(i + 1).and_then(|x| num(x))
            {
                out.total = Some(n);
                i += 2;
                continue;
            }
            let Some(n) = num(t) else {
                if !PAGE_LIST_WORDS.contains(&t) {
                    out.plain = false;
                }
                i += 1;
                continue;
            };
            let next = toks.get(i + 1).copied().unwrap_or_default();
            if matches!(next, "-" | "to" | "bis")
                && let Some(m) = toks.get(i + 2).and_then(|x| num(x))
            {
                out.ranges.push((n.min(m), n.max(m)));
                i += 3;
                continue;
            }
            if PAGE_NOUNS.contains(&next) {
                // `4 pages`: a count, not a page number.
                out.count = Some(n);
                i += 2;
                continue;
            }
            out.ranges.push((n, n));
            i += 1;
        }
        out.ranges.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::new();
        for (a, b) in out.ranges.drain(..) {
            match merged.last_mut() {
                Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        out.ranges = merged;
        if out.ranges.is_empty() && out.count.is_none() {
            out.plain = false;
        }
        out
    }

    /// The claim of an all-phrase, or `None` when the tokens are none.
    fn all_phrase(toks: &[&str], num: &dyn Fn(&str) -> Option<u32>) -> Option<Self> {
        let (first, rest) = toks.split_first()?;
        if !ALL_WORDS.contains(first) {
            return None;
        }
        let mut total = None;
        for (k, t) in rest.iter().enumerate() {
            if ALL_PHRASE_REST.contains(t) {
                continue;
            }
            match num(t) {
                Some(n) if k == 0 => total = Some(n),
                _ => return None,
            }
        }
        if matches!(*first, "both" | "beide")
            && total.is_none()
            && rest.iter().any(|t| PAGE_NOUNS.contains(t))
        {
            total = Some(2);
        }
        Some(PageClaim {
            all: true,
            total,
            ..PageClaim::default()
        })
    }

    /// How many distinct pages the text says were read: every page of the
    /// total for an all-phrase, the pages of the ranges, or the count.
    /// `None` when it does not say.
    pub fn pages_seen(&self) -> Option<u32> {
        if self.all {
            return self.total;
        }
        if !self.ranges.is_empty() {
            return Some(self.ranges.iter().map(|(a, b)| b - a + 1).sum());
        }
        self.count
    }

    /// Whether the text states that every page was read: an all-phrase,
    /// or a plain page list covering 1 to its stated total.
    pub fn is_full(&self) -> bool {
        self.all || self.covers(self.total)
    }

    /// Whether the text is a plain page list covering 1 to `total`.
    pub fn covers(&self, total: Option<u32>) -> bool {
        total.is_some_and(|t| self.plain && self.ranges == [(1, t)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(t: &str) -> PageClaim {
        PageClaim::parse(t)
    }

    #[test]
    fn page_claims_are_read_by_rule() {
        let c = claim("pages 1-10 of 15");
        assert_eq!(c.ranges, [(1, 10)]);
        assert_eq!(c.total, Some(15));
        assert_eq!(c.pages_seen(), Some(10));
        assert!(!c.is_full());
        let c = claim("page 1 of 2");
        assert_eq!((c.pages_seen(), c.total), (Some(1), Some(2)));
        assert!(!claim("1 of 5").is_full());
        let c = claim("pages 1, 3-4, 2 of 4");
        assert_eq!(c.ranges, [(1, 4)]);
        assert!(c.is_full());
        let c = claim("all 4 pages");
        assert!(c.all);
        assert_eq!((c.total, c.pages_seen()), (Some(4), Some(4)));
        let c = claim("both pages");
        assert_eq!((c.total, c.is_full()), (Some(2), true));
        let c = claim("3 pages of 10");
        assert_eq!(
            (c.count, c.total, c.pages_seen(), c.is_full()),
            (Some(3), Some(10), Some(3), false)
        );
        let c = claim("pages 1-3");
        assert_eq!(
            (c.pages_seen(), c.total, c.is_full(), c.covers(Some(3))),
            (Some(3), None, false, true)
        );
        let c = claim("front page only");
        assert_eq!(c, PageClaim::default());
        assert_eq!(c.pages_seen(), None);
        // An en dash in a range reads as a hyphen.
        assert_eq!(claim("pages 2\u{2013}4").ranges, [(2, 4)]);
        // Zero and huge numbers are no pages.
        assert_eq!(claim("page 0 of 999999999").pages_seen(), None);
    }

    /// Texts that mention a whole or every page without saying every page
    /// was read are partial; `N of M` is page N of M pages, never pages N
    /// and M; the German all-phrases are full.
    #[test]
    fn only_a_whole_all_phrase_or_a_covering_list_is_full() {
        let partial = [
            "page 1 complete, page 2 cut off",
            "page 1 of 3 (both sides)",
            "every other page",
            "not all pages",
            "nicht alle Seiten",
            "Seite 1 von 2",
            "page 1/2",
            "pages 1-3, all I could read",
            "all but page 4",
            "pages 1-3 of 3 except the back",
            "full page 1",
        ];
        for t in partial {
            let c = Coverage::from_pages_seen(t);
            assert_eq!(c.extent, Some(Extent::Partial), "{t}");
            assert_eq!(c.parts.as_deref(), Some(t), "{t}");
            assert_eq!(c.deadlines, Some(DeadlineCheck::NotChecked), "{t}");
        }
        for (t, page, total) in [
            ("Seite 1 von 2", 1, 2),
            ("page 1/2", 1, 2),
            ("1 of 5", 1, 5),
        ] {
            let c = claim(t);
            assert_eq!(
                (c.ranges.clone(), c.total),
                (vec![(page, page)], Some(total)),
                "{t}"
            );
            assert_eq!(c.pages_seen(), Some(1), "{t}");
        }
        let full = [
            "all",
            "both",
            "every page",
            "whole",
            "Complete",
            "full",
            "all 4 pages",
            "all pages read",
            "alle",
            "beide",
            "vollständig",
            "komplett",
            "ganz",
            "alle 3 Seiten",
            "beide Seiten",
            "Seiten 1-2 von 2",
            "pages 1-3 of 3",
            "  ALL PAGES  ",
        ];
        for t in full {
            let c = Coverage::from_pages_seen(t);
            assert_eq!(c.extent, Some(Extent::Full), "{t}");
            assert_eq!(c.deadlines, Some(DeadlineCheck::Checked), "{t}");
        }
        assert_eq!(claim("alle 3 Seiten").total, Some(3));
        assert_eq!(claim("beide Seiten").total, Some(2));
        assert_eq!(claim("both sides").total, None);
        // Two numbers are no all-phrase.
        assert!(!claim("all 4 pages 2").all);
    }

    /// The exact mapping of a stored sheet's `pages_seen`.
    #[test]
    fn pages_seen_maps_to_read() {
        let full = Coverage::from_pages_seen("both pages");
        assert_eq!(full.extent, Some(Extent::Full));
        assert_eq!(full.deadlines, Some(DeadlineCheck::Checked));
        assert_eq!(full.from, ReadFrom::PagesSeen);
        assert_eq!(full.content_gap(), None);
        assert_eq!(full.deadline_gap(false), None);
        assert_eq!(
            Coverage::from_pages_seen("all 4 pages").extent,
            Some(Extent::Full)
        );
        assert_eq!(
            Coverage::from_pages_seen("pages 1-2 of 2").extent,
            Some(Extent::Full)
        );
        let part = Coverage::from_pages_seen("page 1 of 5");
        assert_eq!(part.extent, Some(Extent::Partial));
        assert_eq!(part.parts.as_deref(), Some("page 1 of 5"));
        assert_eq!(part.deadlines, Some(DeadlineCheck::NotChecked));
        assert_eq!(part.content_gap(), Some(ContentGap::Partial));
        assert_eq!(part.deadline_gap(false), Some(DeadlineGap::Partial));
        assert_eq!(part.describe(), "read in part (page 1 of 5)");
        // A text that names no total cannot be called full.
        assert_eq!(
            Coverage::from_pages_seen("front page").extent,
            Some(Extent::Partial)
        );
        // A plain page list covering 1 to its total, "2 of 2 pages" is not.
        assert_eq!(
            Coverage::from_pages_seen("2 of 2 pages").extent,
            Some(Extent::Partial)
        );
        let none = Coverage::from_pages_seen("  ");
        assert_eq!(none.from, ReadFrom::NotRecorded);
        assert_eq!(none.content_gap(), Some(ContentGap::NotRecorded));
        assert_eq!(none.describe(), "no reading record");
    }

    #[test]
    fn gaps_follow_the_record() {
        let rec = |extent, deadlines, more| ReadRecord {
            extent,
            parts: None,
            deadlines,
            more,
        };
        let c = Coverage::from_record(&rec(Extent::Full, DeadlineCheck::Checked, Some(false)));
        assert_eq!((c.content_gap(), c.deadline_gap(false)), (None, None));
        // A folder entry's deadlines are never complete.
        assert_eq!(c.deadline_gap(true), Some(DeadlineGap::Pointer));
        let c = Coverage::from_record(&rec(Extent::Full, DeadlineCheck::NotChecked, None));
        assert_eq!(c.deadline_gap(false), Some(DeadlineGap::NotChecked));
        assert_eq!(c.describe(), "read in full; deadlines not checked");
        let c = Coverage::from_record(&rec(Extent::Full, DeadlineCheck::Checked, Some(true)));
        assert_eq!(c.content_gap(), Some(ContentGap::Partial));
        assert_eq!(c.deadline_gap(false), Some(DeadlineGap::Partial));
        assert!(c.describe().ends_with("more in the file than listed"));
        let c = Coverage::from_record(&rec(Extent::Pointer, DeadlineCheck::NotChecked, None));
        assert_eq!(c.content_gap(), Some(ContentGap::Pointer));
        assert_eq!(c.describe(), "not read for content");
        let f = Coverage::folder_default();
        assert_eq!(f.extent, Some(Extent::Pointer));
        assert_eq!(f.from, ReadFrom::FolderDefault);
    }

    fn sheet(extra: &str) -> crate::parse::Parsed {
        let text = format!(
            "---\nid: 2026-01-10-x\ntitle: T\nvault: v\ntype: letter\nsubject: s\ncounterparty: C\ndoc_date: 2026-01-10\nsource: mail:x\nstatus: open\nreviewed: false\n{extra}facts: []\n---\n"
        );
        crate::parse::parse_sheet(
            &text,
            &crate::parse::Location {
                vault: "v",
                file_stem: "2026-01-10-x",
                rel_path: "v/akten/2026-01-10-x.md",
            },
            &crate::model::Config::default(),
        )
    }

    fn errors(p: &crate::parse::Parsed) -> Vec<String> {
        p.issues
            .iter()
            .filter(|f| f.severity == crate::report::Severity::Error)
            .map(|f| f.message.clone())
            .collect()
    }

    /// `read` on a sheet: read as written, `pages_seen` only without it;
    /// a bad field is an error that spells out the form.
    #[test]
    fn sheets_carry_read_and_fall_back_to_pages_seen() {
        let p = sheet(
            "pages_seen: all\nread: {extent: partial, parts: \"pages 1-2 of 5\", deadlines: checked}\n",
        );
        assert!(errors(&p).is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        let c = s.coverage();
        assert_eq!(c.extent, Some(Extent::Partial));
        assert_eq!(c.from, ReadFrom::Field);
        assert_eq!(s.area(), "v");
        let old = sheet("pages_seen: 1 of 5\n").sheet.unwrap();
        assert_eq!(old.read, None);
        assert_eq!(old.coverage().extent, Some(Extent::Partial));
        assert_eq!(old.coverage().from, ReadFrom::PagesSeen);
        assert_eq!(
            sheet("").sheet.unwrap().coverage().from,
            ReadFrom::NotRecorded
        );
        let p = sheet("read: {extent: partial, deadlines: checked}\n");
        assert!(errors(&p).iter().any(|e| e.contains("`parts` is missing")));
        assert_eq!(p.sheet.unwrap().read, None);
        let p = sheet("read: {extent: full}\n");
        assert!(
            errors(&p)
                .iter()
                .any(|e| e.contains("needs `deadlines`") && e.contains("not_checked"))
        );
        let p = sheet("read: all\n");
        assert!(errors(&p).iter().any(|e| e.contains(READ_FIELD_HELP)));
        let p = sheet("read: {extent: most, deadlines: checked, more: maybe}\n");
        let e = errors(&p);
        assert!(e.iter().any(|m| m.contains("`most` is not full")), "{e:?}");
        assert!(e.iter().any(|m| m.contains("read.more")), "{e:?}");
        // A pointer was not read for content: its deadlines are not checked.
        let p = sheet("read: {extent: pointer, deadlines: checked}\n");
        assert!(
            errors(&p)
                .iter()
                .any(|m| m.contains("write deadlines: not_checked")),
            "{:?}",
            p.issues
        );
    }

    /// An entry at a limit without `more: false` may hold less than its
    /// file; a folder entry without `read` is a pointer.
    #[test]
    fn entries_carry_read_with_folder_default_and_limits() {
        let cfg = crate::model::Config::default();
        let entry = |text: &str| {
            crate::index::parse_entry(text, None, &cfg)
                .entry
                .unwrap()
                .coverage()
        };
        let head = "---\nkind: note\ntitle: T\nsummary: S\nsubjects: [s]\n";
        let folder = entry(&format!("{head}path: a/b/\n---\n"));
        assert_eq!(folder.from, ReadFrom::FolderDefault);
        assert_eq!(folder.deadline_gap(true), Some(DeadlineGap::Pointer));
        let file = entry(&format!("{head}path: a/b.md\n---\n"));
        assert_eq!(file.from, ReadFrom::NotRecorded);
        let deadlines: String = (1..=30)
            .map(|d| format!("  - {{date: 2027-01-{:02}, what: \"D{d}\"}}\n", d.min(28)))
            .collect();
        let full = format!(
            "{head}path: a/b.md\nread: {{extent: full, deadlines: checked}}\ndeadlines:\n{deadlines}---\n"
        );
        let c = entry(&full);
        assert!(c.may_hold_more);
        assert_eq!(c.deadline_gap(false), Some(DeadlineGap::Partial));
        let c = entry(&full.replace("checked}", "checked, more: false}"));
        assert!(!c.may_hold_more);
        assert_eq!(c.deadline_gap(false), None);
        assert_eq!(
            c.describe(),
            "read in full; the reader states there are no more"
        );
    }

    #[test]
    fn words_parse_case_insensitively() {
        assert_eq!(Extent::parse(" Partial "), Some(Extent::Partial));
        assert_eq!(Extent::parse("half"), None);
        assert_eq!(Extent::Pointer.to_string(), "pointer");
        assert_eq!(
            DeadlineCheck::parse("not checked"),
            Some(DeadlineCheck::NotChecked)
        );
        assert_eq!(
            DeadlineCheck::parse("Checked"),
            Some(DeadlineCheck::Checked)
        );
        assert_eq!(DeadlineCheck::NotChecked.as_str(), "not_checked");
        assert_eq!(DeadlineCheck::parse("maybe"), None);
    }
}
