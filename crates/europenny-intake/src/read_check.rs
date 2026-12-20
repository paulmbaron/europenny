//! The draft checks of reading coverage (docs/COVERAGE.md): a draft must
//! say how much of its source was read (`read`), an index entry at a limit
//! must say whether more exist, and a claim of `full` is held against the
//! page count of the file where the tool can count it.

use std::path::Path;

use europenny_facts::{Extent, PageClaim, READ_FIELD_HELP, ReadRecord, Severity};

use crate::draft::Problem;
use crate::pdf::{PageCount, is_pdf_name, pdf_page_count};

fn problem(severity: Severity, code: &'static str, message: String) -> Problem {
    Problem {
        severity,
        code,
        message,
    }
}

/// The problem a draft without `read` is refused with; `what` is
/// `document` for a sheet, `file` for an index entry.
pub(crate) fn read_missing(what: &str) -> Problem {
    let pointer = if what == "document" {
        "a sheet is full or partial; pointer (not read for content) is for index entries"
    } else {
        "pointer means not read for content"
    };
    problem(
        Severity::Error,
        "read_missing",
        format!(
            "the draft has no `read` field: say how much of the {what} you read, as {READ_FIELD_HELP}; {pointer}"
        ),
    )
}

/// How many pages a set of files has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageTotal {
    /// Every file is a PDF the tool counted.
    Known(u32),
    /// A PDF whose pages could not be counted, with the reason.
    NotDetermined(String),
    /// No file, or one whose pages the tool does not count (a photo may
    /// show two pages; a mail or a text file has none).
    NotPaged,
}

/// The pages of `files` (absolute paths) when every one is a PDF, counted
/// by [`pdf_page_count`]; anything else is not paged, never guessed.
pub fn page_total(files: &[&Path]) -> PageTotal {
    if files.is_empty() {
        return PageTotal::NotPaged;
    }
    let mut total: u32 = 0;
    for f in files {
        if !is_pdf_name(&f.to_string_lossy()) {
            return PageTotal::NotPaged;
        }
        match pdf_page_count(f) {
            PageCount::Pages(n) => total = total.saturating_add(n),
            PageCount::NotDetermined(why) => return PageTotal::NotDetermined(why),
        }
    }
    PageTotal::Known(total)
}

/// The way out a refusal of `full` offers for one document inside a
/// merged scan.
const MERGED_SCAN: &str = "for one document inside a merged scan, extent: partial with this document's pages is the right form";

/// Problems of a `read` record against the pages of its source, read by
/// the rule of [`PageClaim`]. With a known page count N:
/// - `full` whose text (`parts`, or without it the sheet's `pages_seen`)
///   states another total is refused (`pages_differ`);
/// - `full` is accepted when the text is an all-phrase, or a plain page
///   list covering 1 to N; when the file has one page; otherwise it is
///   refused: no page information (`pages_missing`), fewer pages named
///   (`full_not_full`), or a text that does not say every page
///   (`full_unclear`);
/// - `partial` with another total is a warning;
/// - `more: false` on a record that is `partial` or `pointer` is refused
///   (`more_unverifiable`): the reader cannot know the rest holds nothing.
///
/// A page count that could not be determined is a note, never a refusal.
pub fn read_problems(
    read: &ReadRecord,
    pages_seen: Option<&str>,
    total: &PageTotal,
) -> Vec<Problem> {
    let text = read
        .parts
        .as_deref()
        .or(pages_seen)
        .unwrap_or_default()
        .trim();
    let claim = PageClaim::parse(text);
    let mut out = Vec::new();
    match total {
        PageTotal::NotPaged => {}
        PageTotal::NotDetermined(why) => {
            if read.extent == Extent::Full {
                out.push(problem(
                    Severity::Info,
                    "pages_unknown",
                    format!(
                        "page count not determined ({why}); the claim read: full was not compared with the file"
                    ),
                ));
            }
        }
        PageTotal::Known(n) => {
            let n = *n;
            let other_total = claim.total.filter(|t| *t != n);
            match read.extent {
                Extent::Full => {
                    let refuse = |code, message: String| {
                        problem(Severity::Error, code, format!("{message}; {MERGED_SCAN}"))
                    };
                    if let Some(t) = other_total {
                        out.push(refuse(
                            "pages_differ",
                            format!(
                                "read says `{text}` ({t} pages) but the source has {n} pages; count again"
                            ),
                        ));
                    } else if n <= 1 || claim.is_full() || claim.covers(Some(n)) {
                        // Every page, as far as the text and the file tell.
                    } else if text.is_empty() {
                        out.push(refuse(
                            "pages_missing",
                            format!(
                                "read: full, but the draft does not say which pages: this PDF has {n} pages: say parts: \"pages 1-{n}\" or use partial"
                            ),
                        ));
                    } else if let Some(seen) = claim.pages_seen().filter(|s| *s < n) {
                        out.push(refuse(
                            "full_not_full",
                            format!(
                                "read: full, but `{text}` names {seen} of the source's {n} pages: read the rest, or write extent: partial with the pages you read"
                            ),
                        ));
                    } else {
                        out.push(refuse(
                            "full_unclear",
                            format!(
                                "read: full, but `{text}` does not say that every page was read: this PDF has {n} pages: say parts: \"pages 1-{n}\" or use partial"
                            ),
                        ));
                    }
                }
                Extent::Partial => {
                    if let Some(t) = other_total {
                        out.push(problem(
                            Severity::Warning,
                            "pages_differ",
                            format!(
                                "read.parts says `{text}` ({t} pages) but the source has {n} pages"
                            ),
                        ));
                    }
                }
                _ => {}
            }
            if read.extent != Extent::Full && read.more == Some(false) {
                out.push(problem(
                    Severity::Error,
                    "more_unverifiable",
                    format!(
                        "read.more: false, but the {n}-page source was not read in full: nobody can know the rest holds nothing more; write more: true, or read it all and write extent: full"
                    ),
                ));
            }
        }
    }
    out
}

/// The problem of an entry at the limit of facts or deadlines that does
/// not say whether its file holds more.
pub(crate) fn more_missing(facts: usize, deadlines: usize) -> Problem {
    problem(
        Severity::Error,
        "more_missing",
        format!(
            "the entry holds {facts} facts and {deadlines} deadlines, at the limit of {} facts or {} deadlines: say whether the file holds more, with more: true or more: false under read",
            europenny_facts::MAX_ENTRY_FACTS,
            europenny_facts::MAX_ENTRY_DEADLINES
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use europenny_facts::DeadlineCheck;

    fn rec(extent: Extent, parts: Option<&str>) -> ReadRecord {
        ReadRecord {
            extent,
            parts: parts.map(str::to_string),
            deadlines: DeadlineCheck::Checked,
            more: None,
        }
    }

    fn codes(p: &[Problem]) -> Vec<&'static str> {
        p.iter().map(|x| x.code).collect()
    }

    #[test]
    fn a_full_claim_is_held_against_the_pages() {
        let five = PageTotal::Known(5);
        let short = read_problems(&rec(Extent::Full, Some("pages 1-3")), None, &five);
        assert_eq!(codes(&short), ["full_not_full"]);
        assert!(short[0].message.contains("names 3 of the source's 5 pages"));
        assert_eq!(short[0].severity, Severity::Error);
        let other = read_problems(&rec(Extent::Full, Some("pages 1-4 of 4")), None, &five);
        assert_eq!(codes(&other), ["pages_differ"]);
        assert!(read_problems(&rec(Extent::Full, Some("pages 1-5 of 5")), None, &five).is_empty());
        assert!(read_problems(&rec(Extent::Full, Some("pages 1-5")), None, &five).is_empty());
        assert!(read_problems(&rec(Extent::Full, Some("all pages")), None, &five).is_empty());
        assert!(read_problems(&rec(Extent::Full, Some("alle Seiten")), None, &five).is_empty());
        // Full without page information asks for it on a file of more
        // than one page, and offers partial for a merged scan.
        let bare = read_problems(&rec(Extent::Full, None), None, &five);
        assert_eq!(codes(&bare), ["pages_missing"]);
        assert!(
            bare[0]
                .message
                .contains("this PDF has 5 pages: say parts: \"pages 1-5\" or use partial"),
            "{}",
            bare[0].message
        );
        assert!(bare[0].message.contains("merged scan, extent: partial"));
        assert!(read_problems(&rec(Extent::Full, None), None, &PageTotal::Known(1)).is_empty());
        // Texts that do not say every page are refused for full.
        for t in [
            "pages 1-3, all I could read",
            "every other page",
            "not all pages",
            "front page",
        ] {
            let p = read_problems(&rec(Extent::Full, Some(t)), None, &five);
            assert!(
                matches!(codes(&p)[..], ["full_unclear"] | ["full_not_full"]),
                "{t}: {p:?}"
            );
        }
        // `N of M` and `N/M` are one page of M.
        for t in ["page 1 of 5", "Seite 1 von 5", "page 1/5"] {
            let p = read_problems(&rec(Extent::Full, Some(t)), None, &five);
            assert_eq!(codes(&p), ["full_not_full"], "{t}");
            assert!(p[0].message.contains("names 1 of"), "{t}");
        }
        let two = read_problems(
            &rec(Extent::Full, Some("Seite 1 von 2")),
            None,
            &PageTotal::Known(2),
        );
        assert_eq!(codes(&two), ["full_not_full"]);
        // Without parts, a sheet's pages_seen is held against the file.
        let legacy = read_problems(&rec(Extent::Full, None), Some("1 of 5"), &five);
        assert_eq!(codes(&legacy), ["full_not_full"]);
        // Partial: another total is a warning only.
        let p = read_problems(&rec(Extent::Partial, Some("pages 1-2 of 4")), None, &five);
        assert_eq!(codes(&p), ["pages_differ"]);
        assert_eq!(p[0].severity, Severity::Warning);
        // A count that cannot be determined is a note, never a refusal.
        let n = read_problems(
            &rec(Extent::Full, Some("pages 1-3")),
            None,
            &PageTotal::NotDetermined("encrypted".into()),
        );
        assert_eq!(codes(&n), ["pages_unknown"]);
        assert_eq!(n[0].severity, Severity::Info);
        assert!(n[0].message.starts_with("page count not determined"));
        assert!(
            read_problems(&rec(Extent::Full, Some("x")), None, &PageTotal::NotPaged).is_empty()
        );
    }

    /// `more: false` cannot be verified by the tool; where it knows the
    /// pages and the record is partial or pointer, it is refused.
    #[test]
    fn more_false_on_a_partial_read_is_refused() {
        let five = PageTotal::Known(5);
        for extent in [Extent::Partial, Extent::Pointer] {
            let mut r = rec(extent, Some("pages 1-2 of 5"));
            r.more = Some(false);
            let p = read_problems(&r, None, &five);
            assert_eq!(codes(&p), ["more_unverifiable"], "{extent:?}");
            assert_eq!(p[0].severity, Severity::Error);
            r.more = Some(true);
            assert!(read_problems(&r, None, &five).is_empty());
            r.more = Some(false);
            assert!(read_problems(&r, None, &PageTotal::NotPaged).is_empty());
        }
        let mut full = rec(Extent::Full, Some("all pages"));
        full.more = Some(false);
        assert!(read_problems(&full, None, &five).is_empty());
    }

    #[test]
    fn pages_are_totalled_over_the_files() {
        let tmp = tempfile::tempdir().unwrap();
        let pdf = tmp.path().join("a.pdf");
        std::fs::write(&pdf, crate::pdf::synthetic_pdf(3, false)).unwrap();
        let second = tmp.path().join("b.PDF");
        std::fs::write(&second, crate::pdf::synthetic_pdf(2, true)).unwrap();
        let jpg = tmp.path().join("b.jpg");
        std::fs::write(&jpg, b"not really a photo").unwrap();
        let bad = tmp.path().join("d.pdf");
        std::fs::write(&bad, b"%PDF-1.4 nothing").unwrap();
        assert_eq!(page_total(&[&pdf, &second]), PageTotal::Known(5));
        // A photo may show two pages: not counted, never guessed.
        assert_eq!(page_total(&[&pdf, &jpg]), PageTotal::NotPaged);
        assert_eq!(page_total(&[]), PageTotal::NotPaged);
        assert!(matches!(page_total(&[&bad]), PageTotal::NotDetermined(_)));
    }

    #[test]
    fn missing_fields_are_spelled_out() {
        let m = read_missing("document");
        assert_eq!((m.code, m.severity), ("read_missing", Severity::Error));
        assert!(m.message.contains("extent: full | partial | pointer"));
        assert!(m.message.contains("deadlines: checked | not_checked"));
        let m = more_missing(60, 2);
        assert!(m.message.contains("more: true or more: false"));
    }
}
