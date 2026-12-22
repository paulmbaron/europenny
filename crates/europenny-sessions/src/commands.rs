//! The files a shell command names. Much of what a chat makes comes from
//! the shell and not from the client's file tools: a redirect, a copy, a
//! script with an output path. A pure reading of the command's text: it
//! runs nothing, asks no disk and keeps paths only, never the command, which
//! may hold secrets. What it finds is "named in a command", weaker than
//! "written": whether the command did write it, the view can only ask the
//! disk.
//!
//! Taken, in this order: what a command writes to by its form (a redirect,
//! the target of `cp`, `mv`, `tee`, `touch`, `sed -i` and their PowerShell
//! counterparts, the value of an output option), then any other argument
//! that has the form of a file path: absolute, below `~`, or with a slash
//! and relative to the folder the command runs in, always with a file
//! extension. A `cd` in the command moves that folder. Left out: arguments
//! of commands that only read, URLs, assignments, anything with a variable
//! or a pattern in it, and the text of a heredoc unless an interpreter runs
//! it as a script; there the paths in the script are taken.

use crate::kinds::{FileKind, kind_of};

/// The most text of one command read.
const MAX_COMMAND: usize = 256 * 1024;
/// The longest path taken.
const MAX_PATH: usize = 400;

/// What a command names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Named {
    /// Written to by the form of the command.
    pub targets: Vec<String>,
    /// Other file paths.
    pub mentions: Vec<String>,
    /// Folders it changes to.
    pub folders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Word(String),
    /// `>`, `>>`: the next word is written to.
    Out,
    /// `<`: the next word is read.
    In,
    /// `<<`: the next word ends the text that follows the line.
    Here,
    /// The text of a heredoc.
    Body(String),
    /// The end of a statement.
    End,
}

/// Cut a command into words and marks. `ps`: PowerShell, where a backslash
/// is a letter and the backtick escapes.
fn tokens(cmd: &str, ps: bool) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    let mut word: Option<String> = None;
    let mut waiting: Vec<String> = Vec::new();
    let mut here = false;
    let mut rest = cmd;
    let end_word = |word: &mut Option<String>,
                    out: &mut Vec<Tok>,
                    here: &mut bool,
                    waiting: &mut Vec<String>| {
        if let Some(w) = word.take() {
            if std::mem::take(here) {
                waiting.push(w);
            } else {
                out.push(Tok::Word(w));
            }
        }
    };
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            '\'' | '"' => {
                let w = word.get_or_insert_default();
                let mut esc = false;
                let mut used = after.len();
                for (i, x) in after.char_indices() {
                    if esc {
                        if !matches!(x, '"' | '\\' | '$' | '`') {
                            w.push('\\');
                        }
                        w.push(x);
                        esc = false;
                    } else if x == c {
                        used = i + 1;
                        break;
                    } else if x == '\\' && c == '"' && !ps {
                        esc = true;
                    } else {
                        w.push(x);
                    }
                }
                rest = &after[used..];
                continue;
            }
            '\\' if !ps => {
                let next = after.chars().next();
                if let Some(x) = next.filter(|x| *x != '\n') {
                    word.get_or_insert_default().push(x);
                }
                rest = &after[next.map_or(0, char::len_utf8)..];
                continue;
            }
            '`' if ps => {
                rest = &after[after.chars().next().map_or(0, char::len_utf8)..];
                continue;
            }
            '#' if word.is_none() => {
                rest = &after[after.find('\n').unwrap_or(after.len())..];
                continue;
            }
            '\n' => {
                end_word(&mut word, &mut out, &mut here, &mut waiting);
                rest = after;
                for mark in std::mem::take(&mut waiting) {
                    let mut body = 0;
                    let mut next = rest.len();
                    for l in rest.split_inclusive('\n') {
                        if l.trim() == mark {
                            next = body + l.len();
                            break;
                        }
                        body += l.len();
                    }
                    out.push(Tok::Body(rest[..body].to_string()));
                    rest = &rest[next..];
                }
                out.push(Tok::End);
                continue;
            }
            '>' => {
                // `2>`: the number is the stream, not a word.
                if word
                    .as_ref()
                    .is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit()))
                {
                    word = None;
                }
                end_word(&mut word, &mut out, &mut here, &mut waiting);
                rest = after.strip_prefix('>').unwrap_or(after);
                rest = rest.strip_prefix('|').unwrap_or(rest);
                match rest.strip_prefix('&') {
                    // `>&1`: a stream.
                    Some(r) => {
                        rest = r.trim_start_matches(|x: char| x.is_ascii_digit() || x == '-');
                    }
                    None => out.push(Tok::Out),
                }
                continue;
            }
            '<' => {
                end_word(&mut word, &mut out, &mut here, &mut waiting);
                if let Some(r) = after.strip_prefix("<<") {
                    rest = r;
                    out.push(Tok::In);
                } else if let Some(r) = after.strip_prefix('<').filter(|_| !ps) {
                    rest = r.strip_prefix('-').unwrap_or(r);
                    here = true;
                    out.push(Tok::Here);
                } else {
                    rest = after;
                    out.push(Tok::In);
                }
                continue;
            }
            '&' if after.starts_with('>') => end_word(&mut word, &mut out, &mut here, &mut waiting),
            ';' | '|' | '&' | '(' | ')' => {
                end_word(&mut word, &mut out, &mut here, &mut waiting);
                out.push(Tok::End);
            }
            c if c.is_whitespace() => end_word(&mut word, &mut out, &mut here, &mut waiting),
            c => word.get_or_insert_default().push(c),
        }
        rest = after;
    }
    end_word(&mut word, &mut out, &mut here, &mut waiting);
    out.push(Tok::End);
    out
}

fn absolute(p: &str) -> bool {
    let b = p.as_bytes();
    (p.starts_with('/') && !p.starts_with("//"))
        || p.starts_with("~/")
        || p.starts_with("~\\")
        || (b.len() > 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'/' | b'\\'))
}

/// `p` as a path with only plain characters in it, whole: relative ones
/// below `base`. A colon other than a drive's, a variable, a pattern or a
/// quote says that it is something else.
fn plain(p: &str, base: Option<&str>) -> Option<String> {
    let p = p.trim();
    let abs = absolute(p);
    let body = if abs && p.as_bytes().get(1) == Some(&b':') {
        &p[2..]
    } else {
        p
    };
    let ok = !body.is_empty()
        && p.len() <= MAX_PATH
        && body.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(
                    c,
                    '/' | '\\' | '.' | '-' | '_' | ' ' | '+' | ',' | '@' | '~'
                )
        })
        && !p.starts_with(['-', '@', '+', ','])
        && !p.starts_with("//")
        && !["/dev/", "/proc/", "/sys/"]
            .iter()
            .any(|d| p.starts_with(d))
        && !p.eq_ignore_ascii_case("nul");
    if !ok {
        return None;
    }
    if abs {
        return Some(p.to_string());
    }
    if p.starts_with('~') {
        return None;
    }
    base.map(|b| format!("{}/{p}", b.trim_end_matches(['/', '\\'])))
}

/// The last part of a path.
fn name(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// True when the last part ends in a file extension: up to 8 letters and
/// digits with a letter among them, after a name.
pub(crate) fn has_extension(p: &str) -> bool {
    name(p).rsplit_once('.').is_some_and(|(stem, x)| {
        !stem.is_empty()
            && (1..=8).contains(&x.len())
            && x.bytes().all(|b| b.is_ascii_alphanumeric())
            && x.bytes().any(|b| b.is_ascii_alphabetic())
    })
}

/// An argument with the form of a file path.
fn mention(w: &str, base: Option<&str>) -> Option<String> {
    (has_extension(w) && w.contains(['/', '\\']))
        .then(|| plain(w, base))
        .flatten()
}

/// A path in typed words: a file as [`mention`] sees one, or a whole path
/// of a folder at least two levels deep.
pub(crate) fn typed_path(w: &str, base: Option<&str>) -> Option<String> {
    let w = w.trim_end_matches(['/', '\\']);
    let deep = w.matches(['/', '\\']).count() > 1;
    if absolute(w) && (deep || has_extension(w)) {
        plain(w, None)
    } else {
        mention(w, base)
    }
}

fn add(list: &mut Vec<String>, p: Option<String>) {
    if let Some(p) = p
        && !list.contains(&p)
    {
        list.push(p);
    }
}

/// Programs that only read what they name, or remove it.
const READERS: [&str; 34] = [
    "cat",
    "head",
    "tail",
    "less",
    "more",
    "grep",
    "egrep",
    "rg",
    "ls",
    "dir",
    "wc",
    "diff",
    "file",
    "stat",
    "find",
    "awk",
    "echo",
    "printf",
    "type",
    "rm",
    "rmdir",
    "test",
    "[",
    "cmp",
    "sort",
    "sha256sum",
    "export",
    "get-content",
    "get-childitem",
    "get-item",
    "select-string",
    "test-path",
    "remove-item",
    "write-host",
];
/// Programs whose last argument is written.
const TO_LAST: [&str; 9] = [
    "cp",
    "mv",
    "copy",
    "move",
    "install",
    "rsync",
    "ln",
    "copy-item",
    "move-item",
];
/// Programs whose arguments are all written.
const TO_ALL: [&str; 7] = [
    "tee",
    "touch",
    "out-file",
    "set-content",
    "add-content",
    "new-item",
    "tee-object",
];
const INTERPRETERS: [&str; 10] = [
    "python",
    "python3",
    "py",
    "node",
    "perl",
    "ruby",
    "bash",
    "sh",
    "powershell",
    "pwsh",
];
/// Options whose value is written.
const OUTPUTS: [&str; 7] = [
    "-o",
    "--output",
    "--out",
    "--outfile",
    "--output-file",
    "-outfile",
    "-destination",
];

/// One statement: its words, where it redirects to, the texts it is given.
fn statement(
    words: &[String],
    out: &[String],
    bodies: &[String],
    base: &mut Option<String>,
    n: &mut Named,
) {
    let here = base.clone();
    let here = here.as_deref();
    for w in out {
        add(&mut n.targets, plain(w, here));
    }
    // Assignments before the program.
    let first = words
        .iter()
        .position(|w| !(w.contains('=') && !w.starts_with(['-', '/'])))
        .unwrap_or(words.len());
    let Some((program, args)) = words[first..].split_first() else {
        return;
    };
    let program = name(program).to_lowercase();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    let values: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if matches!(program, "cd" | "pushd" | "set-location") {
        let to = values.first().and_then(|w| plain(w, here));
        add(&mut n.folders, to.clone());
        // An unknown folder: what follows is relative to nothing known.
        *base = to;
        return;
    }
    let lower: Vec<String> = args.iter().map(|a| a.to_lowercase()).collect();
    for (i, a) in lower.iter().enumerate() {
        let value = if OUTPUTS.contains(&a.as_str()) {
            args.get(i + 1).map(String::as_str)
        } else {
            a.split_once('=')
                .filter(|(k, _)| OUTPUTS.contains(k))
                .and_then(|_| args[i].split_once('='))
                .map(|(_, v)| v)
        };
        // `-o` means other things too: only what looks like a file.
        if let Some(v) = value.filter(|v| has_extension(v)) {
            add(&mut n.targets, plain(v, here));
        }
    }
    if program == "git"
        && let Some(i) = args.iter().position(|a| a == "-C")
    {
        add(&mut n.folders, args.get(i + 1).and_then(|w| plain(w, here)));
    }
    if TO_LAST.contains(&program) && values.len() > 1 {
        let to = values[values.len() - 1];
        let target = plain(to, here);
        // Into a folder: the files keep their names.
        if has_extension(to)
            || values.len() == 2 && !to.ends_with(['/', '\\', '.']) && !has_extension(values[0])
        {
            add(&mut n.targets, target);
        } else if let Some(dir) = target {
            for v in &values[..values.len() - 1] {
                add(&mut n.targets, plain(name(v), Some(&dir)));
            }
        }
        return;
    }
    if TO_ALL.contains(&program) {
        for v in values.iter().filter(|v| has_extension(v)) {
            add(&mut n.targets, plain(v, here));
        }
        return;
    }
    if program == "sed" {
        if args
            .iter()
            .any(|a| a.starts_with("-i") || a == "--in-place")
        {
            for v in values.iter().filter(|v| has_extension(v)) {
                add(&mut n.targets, plain(v, here));
            }
        }
        return;
    }
    if READERS.contains(&program) {
        return;
    }
    let runs = INTERPRETERS.contains(&program);
    for a in args {
        if runs && a.contains(char::is_whitespace) {
            script(a, here, n);
        } else {
            let v = a.split_once('=').map_or(a.as_str(), |(_, v)| v);
            if a.starts_with('-') || !a.contains('=') {
                add(&mut n.mentions, mention(v, here));
            }
        }
    }
    if runs {
        for b in bodies {
            script(b, here, n);
        }
    }
}

/// The file paths in the text of a script.
fn script(text: &str, base: Option<&str>, n: &mut Named) {
    for w in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '=' | '<' | '>'
            )
    }) {
        add(&mut n.mentions, mention(&w.replace("\\\\", "\\"), base));
    }
}

/// The files and folders `command` names, run in `cwd`; `ps` for
/// PowerShell. A pure decision on the strings.
pub(crate) fn named_in(command: &str, cwd: Option<&str>, ps: bool) -> Named {
    let mut n = Named::default();
    let mut end = command.len().min(MAX_COMMAND);
    while !command.is_char_boundary(end) {
        end -= 1;
    }
    let mut base = cwd.map(str::to_string);
    let (mut words, mut out, mut bodies) = (Vec::new(), Vec::new(), Vec::new());
    let mut toks = tokens(&command[..end], ps).into_iter().peekable();
    while let Some(t) = toks.next() {
        match t {
            Tok::Word(w) => words.push(w),
            Tok::Body(b) => bodies.push(b),
            Tok::Here => {}
            Tok::Out | Tok::In => {
                if let Some(Tok::Word(w)) = toks.next_if(|x| matches!(x, Tok::Word(_)))
                    && t == Tok::Out
                {
                    out.push(w);
                }
            }
            Tok::End => {
                statement(&words, &out, &bodies, &mut base, &mut n);
                words.clear();
                out.clear();
                bodies.clear();
            }
        }
    }
    let targets = std::mem::take(&mut n.targets);
    // An image a command does not write to is one it looks at.
    n.mentions
        .retain(|m| !targets.contains(m) && kind_of(m) != FileKind::Image);
    n.targets = targets;
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(c: &str) -> (Vec<String>, Vec<String>) {
        let n = named_in(c, Some("/w/app"), false);
        (n.targets, n.mentions)
    }

    #[test]
    fn what_a_shell_command_writes_by_its_form() {
        for (cmd, want) in [
            ("echo hi > notes.md", vec!["/w/app/notes.md"]),
            ("make 2>&1 | tee -a out/log.txt", vec!["/w/app/out/log.txt"]),
            ("run >> /var/x/a.log 2>/dev/null", vec!["/var/x/a.log"]),
            ("cp a.txt '/b/my file.txt'", vec!["/b/my file.txt"]),
            (
                "cp src/a.txt src/b.txt /out/",
                vec!["/out/a.txt", "/out/b.txt"],
            ),
            ("mv old.rs new.rs", vec!["/w/app/new.rs"]),
            ("touch x.txt ~/y.txt", vec!["/w/app/x.txt", "~/y.txt"]),
            ("sed -i 's/a/b.c/' src/x.rs", vec!["/w/app/src/x.rs"]),
            ("cc main.c -o /b/tool.bin", vec!["/b/tool.bin"]),
            ("gen --output=out.json", vec!["/w/app/out.json"]),
            ("plot data.csv -o charts/a.png", vec!["/w/app/charts/a.png"]),
            ("cd /else && echo > f.txt", vec!["/else/f.txt"]),
            ("cd \"$X\" && echo > f.txt", vec![]),
            ("echo > \"$X/f.txt\"", vec![]),
            (
                "cat > a.md <<'EOF'\ntoken > /secret/x.txt\nEOF\necho > b.md",
                vec!["/w/app/a.md", "/w/app/b.md"],
            ),
        ] {
            assert_eq!(sh(cmd).0, want, "{cmd}");
        }
    }

    #[test]
    fn other_paths_are_mentions_and_readers_and_secrets_are_not() {
        assert_eq!(
            sh("python tools/gen.py --in=data/a.csv X=/k/y.txt").1,
            ["/w/app/tools/gen.py", "/w/app/data/a.csv"]
        );
        assert_eq!(
            sh("python - <<'EOF'\nopen('/w/out.csv','w')\nopen(\"sub/b.txt\")\nEOF").1,
            ["/w/out.csv", "/w/app/sub/b.txt"]
        );
        for cmd in [
            "cat /etc/a.conf",
            "grep x src/a.rs",
            "curl https://user:pw@host/x/y.html",
            "TOKEN=abc/def.txt run",
            "login --key wJalrXUt/K7MDENG/bPxRfiCY",
            "python look.py shots/a.png",
            "run eyJhbGci.eyJzdWIi.c2lnbmF0dXJl",
            "scp a.b@host:/x/y.txt",
            "ls src/*.rs",
            "echo '/x/y.txt'",
        ] {
            assert_eq!(sh(cmd), (vec![], vec![]), "{cmd}");
        }
    }

    #[test]
    fn powershell_and_folders() {
        let n = named_in(
            "Set-Location 'C:\\w\\app'; Get-Date | Out-File -FilePath out\\d.txt; Copy-Item a.txt D:\\b\\c.txt",
            None,
            true,
        );
        assert_eq!(n.folders, ["C:\\w\\app"]);
        assert_eq!(n.targets, ["C:\\w\\app/out\\d.txt", "D:\\b\\c.txt"]);
        let n = named_in("git -C /r/x status; cd sub", Some("/w"), false);
        assert_eq!(n.folders, ["/r/x", "/w/sub"]);
        // Broken input ends without a panic.
        for c in [
            "cat > ",
            "'",
            "\"\\",
            "<<",
            "<<X\n",
            "\u{e4}> \u{e4}.txt",
            "`",
        ] {
            named_in(c, None, false);
            named_in(c, None, true);
        }
    }
}
