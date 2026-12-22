//! What counts as a knowledge artifact, and where one is named in a text.
//!
//! The one rule, by kind of file: a document (a letter, a note, a ledger, a
//! data sheet, a plan, a page) counts wherever it lies. Any other file (source,
//! build, configuration) counts by itself only outside a git repository,
//! and ranks low there; inside one the repository is the item. An image
//! counts when the person named its path, a file tool wrote it or a command
//! writes to it, and ranks below the documents: a picture the chat made, not
//! a screenshot it looked at.

/// The kind of a file, by its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Document,
    Image,
    Other,
}

const DOCUMENTS: [&str; 32] = [
    "pdf", "md", "markdown", "txt", "rtf", "doc", "docx", "docm", "odt", "pages", "tex", "epub",
    "xls", "xlsx", "xlsm", "xlsb", "ods", "numbers", "csv", "tsv", "ppt", "pptx", "odp", "html",
    "htm", "eml", "msg", "ics", "vcf", "ipynb", "rst", "org",
];
const IMAGES: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "ico",
];

/// The kind of the file at `path`. A pure decision.
pub fn kind_of(path: &str) -> FileKind {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let x = name.rsplit_once('.').map(|(_, x)| x.to_lowercase());
    match x.as_deref() {
        Some(x) if DOCUMENTS.contains(&x) => FileKind::Document,
        Some(x) if IMAGES.contains(&x) => FileKind::Image,
        _ => FileKind::Other,
    }
}

/// A page on the web.
pub(crate) fn is_link(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// The web links in a text, each once, in order.
pub(crate) fn links_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("http") {
        rest = &rest[i..];
        if !is_link(rest) {
            rest = &rest[4..];
            continue;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || "\"'`<>()[]{}\\,|".contains(c))
            .unwrap_or(rest.len());
        let link = rest[..end].trim_end_matches(['.', ';', ':', '!', '?', '*']);
        if link.len() > "https://".len() && !out.iter().any(|x| x == link) {
            out.push(link.to_string());
        }
        rest = &rest[end..];
    }
    out
}

/// What the person names in typed words: links, and paths of files and
/// folders, whole, below `~`, or with a slash and a file extension and
/// relative to `base`. A path with spaces is seen only in quotes.
pub(crate) fn given_in(text: &str, base: Option<&str>) -> Vec<String> {
    let mut out = links_in(text);
    let mut add = |w: &str| {
        let w = w
            .trim_start_matches(['@', '(', '[', '<', '*'])
            .trim_end_matches([
                '.', ',', ';', ':', '!', '?', ')', ']', '>', '*', '\'', '"', '`',
            ]);
        let p = (!w.contains("://"))
            .then(|| crate::commands::typed_path(w, base))
            .flatten();
        let hit = p.is_some();
        if let Some(p) = p.filter(|p| !out.contains(p)) {
            out.push(p);
        }
        hit
    };
    for line in text.lines() {
        let mut rest = line.trim_start();
        while let Some(c) = rest.chars().next() {
            let close = match c {
                '"' | '\'' | '`' => Some(c),
                '\u{201e}' | '\u{201c}' => Some('\u{201d}'),
                _ => None,
            };
            let body = &rest[c.len_utf8()..];
            // A quoted path is taken whole; other quotes are read word by
            // word.
            let whole = close
                .and_then(|q| body.find([q, '\u{201c}']))
                .filter(|e| add(&body[..*e]));
            rest = if let Some(e) = whole {
                body[e..].trim_start_matches(|c: char| !c.is_whitespace())
            } else {
                let word = if close.is_some() { body } else { rest };
                let e = word.find(char::is_whitespace).unwrap_or(word.len());
                add(&word[..e]);
                &word[e..]
            }
            .trim_start();
        }
    }
    out
}

/// A page a chat published through a tool.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Page {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub url: String,
}

/// Tools that publish a page also when the call names no title. The one
/// place that knows tools by name.
const PUBLISHERS: [&str; 4] = [
    "Artifact",
    "publish_version",
    "publish_files",
    "edit_version",
];

/// True when a tool call may make a page: it gives one a title, or the tool
/// is known to publish.
pub(crate) fn publishes(tool: &str, title: Option<&str>) -> bool {
    title.is_some_and(|t| !t.trim().is_empty())
        || PUBLISHERS.contains(&tool.rsplit("__").next().unwrap_or(tool))
}

/// The page such a call made, from its result: only when the result names
/// exactly one link, without a query (which may carry a key).
pub(crate) fn page_of(result: &str, title: Option<String>) -> Option<Page> {
    let mut links = links_in(result);
    let url = links
        .pop()
        .filter(|u| links.is_empty() && !u.contains('?'))?;
    let title = title.or_else(|| {
        let v: serde_json::Value = serde_json::from_str(result).ok()?;
        Some(v.get("title")?.as_str()?.to_string())
    });
    Some(Page {
        title: title
            .map(|t| {
                europenny_facts::one_line(&t)
                    .chars()
                    .take(200)
                    .collect::<String>()
            })
            .filter(|t| !t.is_empty()),
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_extension() {
        for (p, k) in [
            ("C:\\a\\Letter.PDF", FileKind::Document),
            ("/w/notes.md", FileKind::Document),
            ("shot.png", FileKind::Image),
            ("/w/a.rs", FileKind::Other),
            ("/w.md/Makefile", FileKind::Other),
        ] {
            assert_eq!(kind_of(p), k, "{p}");
        }
    }

    #[test]
    fn what_the_person_names() {
        for (text, want) in [
            (
                "Look at C:\\papers\\a.pdf, please.",
                vec!["C:\\papers\\a.pdf"],
            ),
            (
                "\"C:\\my papers\\a b.pdf\" is it",
                vec!["C:\\my papers\\a b.pdf"],
            ),
            (
                "@docs/plan.md and ~/x.csv!",
                vec!["/w/docs/plan.md", "~/x.csv"],
            ),
            ("the repo /home/m/tool", vec!["/home/m/tool"]),
            (
                "see [it](https://example.org/a?b=1).",
                vec!["https://example.org/a?b=1"],
            ),
            ("it's and/or 1/2, isn't it? /clear", vec![]),
            ("a \"quoted word\" and 'x/y.md'", vec!["/w/x/y.md"]),
            ("\u{201e}/a/b c.md\u{201c} gelesen", vec!["/a/b c.md"]),
        ] {
            assert_eq!(given_in(text, Some("/w")), want, "{text}");
        }
        for t in ["\"", "'\u{e4}", "http", "https://", "\u{201e}\u{201c}"] {
            given_in(t, None);
        }
    }

    #[test]
    fn a_page_needs_a_publishing_call_and_one_link() {
        assert!(publishes("mcp__x__create_page", Some("Plan")));
        assert!(publishes("mcp__x__publish_version", None));
        assert!(!publishes("WebSearch", None));
        let p = page_of(
            "{\"title\":\"Plan\",\"url\":\"https://example.org/p/1\"}",
            None,
        );
        let page = Page {
            title: Some("Plan".into()),
            url: "https://example.org/p/1".into(),
        };
        assert_eq!(p, Some(page));
        for r in [
            "https://example.org/a https://example.org/b",
            "https://example.org/a?token=x",
            "done",
        ] {
            assert_eq!(page_of(r, Some("T".into())), None, "{r}");
        }
    }
}
