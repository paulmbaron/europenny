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

/// The kind of the file at `path`. A pure decision.
pub fn kind_of(path: &str) -> FileKind {
    if europenny_intake::is_document(path) {
        FileKind::Document
    } else if europenny_intake::is_picture(path) {
        FileKind::Image
    } else {
        FileKind::Other
    }
}

/// [`europenny_facts::matching::fold`]; plain text, as nearly every path is,
/// takes the short way.
pub(crate) fn folded(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_lowercase()
    } else {
        europenny_facts::matching::fold(s)
    }
}

/// A page on the web.
pub(crate) fn is_link(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// `link` as it is kept: without its query and fragment, which may carry a
/// key; `None` when it has a name or password before the host.
fn safe(link: &str) -> Option<&str> {
    let host = link.split_once("://")?.1.split('/').next()?;
    (!host.contains('@')).then(|| link.split(['?', '#']).next().unwrap_or(link))
}

/// What ends a link in a text.
fn ends_link(c: char) -> bool {
    c.is_whitespace() || "\"'`<>()[]{}\\,|".contains(c)
}

/// The web links in a text, as they are kept, each once, in order.
pub(crate) fn links_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("http") {
        rest = &rest[i..];
        if !is_link(rest) {
            rest = &rest[4..];
            continue;
        }
        let end = rest.find(ends_link).unwrap_or(rest.len());
        let link = rest[..end].trim_end_matches(['.', ';', ':', '!', '?', '*']);
        if let Some(link) = safe(link)
            && link.len() > "https://".len()
            && !out.iter().any(|x| x == link)
        {
            out.push(link.to_string());
        }
        rest = &rest[end..];
    }
    out
}

/// The target of a markdown link and what follows it, `s` from behind its
/// `](` on: up to the bracket that closes it.
fn target(s: &str) -> Option<(&str, &str)> {
    let mut open = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => open += 1,
            ')' if open == 0 => {
                return Some((s[..i].trim_matches(['<', '>', ' ']), &s[i + 1..]));
            }
            ')' => open -= 1,
            _ => {}
        }
    }
    None
}

/// `w` without the place in the document it names: `a.pdf#page=3`,
/// `a.md:12:5`. A `#` may also be part of the name: `No #4.pdf#page=3`.
fn without_place(w: &str) -> Option<&str> {
    let line = w.trim_end_matches(|c: char| c == ':' || c.is_ascii_digit());
    w.match_indices('#')
        .map(|(i, _)| &w[..i])
        .chain((line.len() < w.len()).then_some(line))
        .find(|d| kind_of(d) == FileKind::Document)
}

/// `w` as a file dragged into a terminal on macOS and Linux means it: a
/// backslash before a sign says that the sign belongs to the name.
fn unescaped(w: &str) -> String {
    let mut out = String::new();
    let mut signs = w.chars().peekable();
    while let Some(c) = signs.next() {
        if c != '\\' || signs.peek().is_none_or(|n| n.is_alphanumeric()) {
            out.push(c);
        }
    }
    out
}

/// `w` without the signs around a path in a sentence.
fn bare(w: &str) -> &str {
    w.trim_start_matches(['@', '(', '[', '<', '*'])
        .trim_end_matches([
            '.', ',', ';', ':', '!', '?', ')', ']', '>', '*', '\'', '"', '`', '\u{201c}',
            '\u{201d}',
        ])
}

/// True when a quoted text is no single path: behind a `;`, `=` or `$` in it
/// stands something that is a path of its own, as in two paths with a `;`
/// between them or in a command.
fn holds_more(quoted: &str) -> bool {
    let signs = [';', '=', '$'];
    quoted.split_once(signs).is_some_and(|(_, after)| {
        after
            .split(|c: char| c.is_whitespace() || signs.contains(&c))
            .any(|w| crate::commands::typed_path(bare(w), Some("/"), false).is_some())
    })
}

/// What the person names in typed words: links, and paths of files and
/// folders, whole (also as `file:///`), below `~`, or with a slash and a file
/// extension and relative to `base`; a place in a document behind its path
/// is left out. A path with spaces, or with signs such as `#` and `%`, is
/// seen only in quotes or angle brackets, as the target of a markdown link,
/// or with backslashes before the spaces. A network path is not taken.
pub(crate) fn given_in(text: &str, base: Option<&str>) -> Vec<String> {
    // Most messages name none.
    if !text.contains(['/', '\\']) {
        return Vec::new();
    }
    let mut out = links_in(text);
    let mut add = |w: &str, marked: bool| {
        let w = match w.starts_with("file:///") {
            true => crate::transcript::path_of_uri(w),
            false => (!w.contains("://")).then(|| w.to_string()),
        };
        let typed = |w: &str| crate::commands::typed_path(w, base, marked);
        let p = w.and_then(|w| {
            // `a.pdf#page=3` could be a name in quotes, but is hardly meant.
            let doc = without_place(&w).filter(|_| kind_of(&w) != FileKind::Document);
            let named = doc.filter(|d| w[d.len()..].starts_with('#'));
            typed(named.unwrap_or(&w)).or_else(|| typed(doc?))
        });
        let hit = p.is_some();
        if let Some(p) = p.filter(|p| !out.contains(p)) {
            out.push(p);
        }
        hit
    };
    for line in text.lines() {
        let mut rest = line.trim_start();
        while let Some(c) = rest.chars().next() {
            // `@"a path"` is a quoted path.
            let quote = ['"', '\'', '`', '\u{201e}', '\u{201c}'];
            if c == '@' && rest[1..].starts_with(quote) {
                rest = &rest[1..];
                continue;
            }
            let close = match c {
                '"' | '\'' | '`' => Some(c),
                '<' => Some('>'),
                '\u{201e}' | '\u{201c}' => Some('\u{201d}'),
                _ => None,
            };
            let body = &rest[c.len_utf8()..];
            // A quoted path is taken whole; other quotes, also with several
            // paths in them, are read word by word.
            let whole = close
                .and_then(|q| body.find([q, '\u{201c}']))
                .filter(|e| !holds_more(&body[..*e]) && add(&body[..*e], true));
            rest = if let Some(e) = whole {
                body[e..].trim_start_matches(|c: char| !c.is_whitespace())
            } else {
                let word = if close.is_some() { body } else { rest };
                // Up to a space that belongs to no name, or to a quote that
                // opens behind a colon or a bracket.
                let unix = word.starts_with('/') || word.starts_with("~/");
                let mut before = ' ';
                let e = word
                    .find(|c: char| {
                        let opens = matches!(before, ':' | '(' | '[' | '=')
                            && matches!(c, '"' | '\'' | '`' | '<' | '\u{201e}' | '\u{201c}');
                        let named = unix && before == '\\';
                        before = c;
                        (c.is_whitespace() && !named) || opens
                    })
                    .unwrap_or(word.len());
                let link = word[..e].find("](").and_then(|i| target(&word[i + 2..]));
                // A link writes a space as `%20`; a file URI is read above.
                let plain = |t: &str| {
                    let uri = t.contains("://");
                    let text = crate::transcript::decoded(t).filter(|_| !uri);
                    text.unwrap_or_else(|| t.to_string())
                };
                match link.filter(|(t, _)| add(&plain(t), true)) {
                    Some((_, after)) => after,
                    None => {
                        let name = bare(&word[..e]);
                        if unix && name.contains('\\') {
                            add(&unescaped(name), true);
                        } else {
                            add(name, false);
                        }
                        &word[e..]
                    }
                }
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

/// Tools that publish a page. The one place that knows tools by name.
const PUBLISHERS: [&str; 4] = [
    "Artifact",
    "publish_version",
    "publish_files",
    "edit_version",
];

/// True for a tool whose call may make a page.
pub(crate) fn publishes(tool: &str) -> bool {
    PUBLISHERS.contains(&tool.rsplit("__").next().unwrap_or(tool))
}

/// The page such a call made, from its result: only when the result names
/// exactly one link, and that without a fragment, which may be its key.
pub(crate) fn page_of(result: &str, title: Option<String>) -> Option<Page> {
    let fragment = |w: &str| w.contains("://") && w.contains('#');
    if result.split(ends_link).any(fragment) {
        return None;
    }
    let mut links = links_in(result);
    let url = links.pop().filter(|_| links.is_empty())?;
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
    fn folding_is_the_same_the_short_way() {
        let ascii: String = (0u8..128).map(char::from).collect();
        for s in [ascii.as_str(), "Gr\u{f6}\u{df}e/A.md", ""] {
            assert_eq!(folded(s), europenny_facts::matching::fold(s));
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
                vec!["https://example.org/a"],
            ),
            ("it's and/or 1/2, isn't it? /clear", vec![]),
            ("a \"quoted word\" and 'x/y.md'", vec!["/w/x/y.md"]),
            ("\u{201e}/a/b c.md\u{201c} gelesen", vec!["/a/b c.md"]),
            (
                "File:\"/a/b (1).md\" (\"/c d/e f.md\")",
                vec!["/a/b (1).md", "/c d/e f.md"],
            ),
            ("at \\\\host\\share\\a.md and //host/share/b.md", vec![]),
            (
                "@\"/a/b c.md\" and @'/a/d e.md', @/a/f.md",
                vec!["/a/b c.md", "/a/d e.md", "/a/f.md"],
            ),
            (
                "file:///a/b%20c.md, (file:///C:/d/e.md) file://host/x/f.md",
                vec!["/a/b c.md", "C:/d/e.md"],
            ),
            (
                "see [my plan](/a/b c (1).md), [x](</d e/f.md>). [g](file:///h/i.md) [j](k/l.md)",
                vec!["/a/b c (1).md", "/d e/f.md", "/h/i.md", "/w/k/l.md"],
            ),
            ("[a](b", vec![]),
            // As a terminal on macOS and Linux puts in a file dragged there.
            (
                "/Users/ann/My\\ Lease.pdf ~/In/My\\ Plan\\ \\(1\\).md, C:\\w\\ a/b.md",
                vec![
                    "/Users/ann/My Lease.pdf",
                    "~/In/My Plan (1).md",
                    "/w/a/b.md",
                ],
            ),
            (
                "</a/b c.md> and <C:/x/y z.pdf>, <~/q r.md>; <b>1/2</b> <i",
                vec!["/a/b c.md", "C:/x/y z.pdf", "~/q r.md"],
            ),
            // Signs in a name count where its end is clear.
            (
                "\"C:/in/Bestellung #123.pdf\", '/in/100% sicher.pdf' </in/a=b; c.md> /in/No\\ \\#4\\ \\$5.pdf",
                vec![
                    "C:/in/Bestellung #123.pdf",
                    "/in/100% sicher.pdf",
                    "/in/a=b; c.md",
                    "/in/No #4 $5.pdf",
                ],
            ),
            (
                "[a](/in/x^2 #1.pdf) [b](/in/my%20plan.md) [c](k/100% l.md) [d](file:///in/5%25%20off.md) \"/in/No #1.pdf#page=3\"",
                vec![
                    "/in/x^2 #1.pdf",
                    "/in/my plan.md",
                    "/w/k/100% l.md",
                    "/in/5% off.md",
                    "/in/No #1.pdf",
                ],
            ),
            (
                "/in/a#1.pdf /in/100%.pdf /in/a=b.md \"$HOME/a.md\" \"%TEMP%/a.md\"",
                vec![],
            ),
            // Several paths in quotes, and a command, are read word by word.
            (
                "\"./a.pdf; ./b.pdf\" `cp ./c.pdf $X/d.pdf` \"/a/e.md; ls /a/b\" \"x=k/f.md /a/g.md\"",
                vec![
                    "/w/./a.pdf",
                    "/w/./b.pdf",
                    "/w/./c.pdf",
                    "/a/e.md",
                    "/a/b",
                    "/a/g.md",
                ],
            ),
            // The place in a document is not its name.
            (
                "C:/a/b.pdf:12 /a/c.md:3:7, \"/a/d e.pdf#page=3\" <file:///a/f%20g.pdf#page=2>",
                vec!["C:/a/b.pdf", "/a/c.md", "/a/d e.pdf", "/a/f g.pdf"],
            ),
            ("/a/b.rs:12 /a/b#c:1 x/y:3", vec![]),
            (
                "https://user:pw@host/p https://u:p#w@h/x https://h/@me/x#k",
                vec!["https://h/@me/x"],
            ),
            (
                "https://h/d/1/edit#gid=0, https://h/auth/setup?t=1#install --password=ab/cd.ef1",
                vec!["https://h/d/1/edit", "https://h/auth/setup"],
            ),
        ] {
            assert_eq!(given_in(text, Some("/w")), want, "{text}");
        }
        for t in ["\"", "'\u{e4}", "http", "https://", "\u{201e}\u{201c}"] {
            given_in(t, None);
        }
    }

    #[test]
    fn a_page_needs_a_publishing_call_and_one_link() {
        assert!(publishes("mcp__x__publish_version") && publishes("Artifact"));
        assert!(!publishes("mcp__x__create_page") && !publishes("WebSearch"));
        let p = page_of(
            "{\"title\":\"Plan\",\"url\":\"https://example.org/p/1\"}",
            None,
        );
        let page = Page {
            title: Some("Plan".into()),
            url: "https://example.org/p/1".into(),
        };
        assert_eq!(p, Some(page));
        let cut = page_of("https://example.org/a?token=x", None).unwrap();
        assert_eq!(cut.url, "https://example.org/a");
        for r in [
            "https://example.org/a https://example.org/b",
            "https://user:pw@example.org/a",
            "https://example.org/a#key",
            "https://example.org/a?b=1#key",
            "done",
        ] {
            assert_eq!(page_of(r, Some("T".into())), None, "{r}");
        }
    }
}
