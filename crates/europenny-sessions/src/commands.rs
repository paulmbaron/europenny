//! The files a shell command writes. Much of what a chat makes comes from
//! the shell and not from the client's file tools: a redirect, a copy, a
//! program with an output option. A pure reading of the command's text: it
//! runs nothing, asks no disk and keeps paths only, never the command, which
//! may hold secrets.
//!
//! Taken: what a command writes to by its form (a redirect, the target of
//! `cp`, `mv`, `tee`, `touch`, `sed -i` and their PowerShell counterparts,
//! the value of a known output option), and the folders of `cd` and
//! `git -C`. No other argument is looked at, no value of any other option,
//! and no text of a heredoc or here-string: a key can look like a path. A
//! variable is followed when the same command gives it its value; a target
//! whose path is not known (another variable, a pattern, a network path) is
//! counted, never guessed.

use std::collections::HashMap;

/// The most text of one command read.
const MAX_COMMAND: usize = 256 * 1024;
/// The longest path taken.
const MAX_PATH: usize = 400;

/// Stands in a word for a `$` the shell replaces.
const VAR: char = '\u{1}';
/// Stands in a word for a pattern, or for a text that is not kept.
const OPAQUE: char = '\u{2}';

/// What a command writes, and where it works.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Named {
    /// Written to by the form of the command.
    pub targets: Vec<String>,
    /// Folders it changes to.
    pub folders: Vec<String>,
    /// Write targets whose path is not known.
    pub unresolved: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Word(String),
    /// `>`, `>>`: the next word is written to.
    Out,
    /// `<`: the next word is read.
    In,
    /// The end of a statement.
    End,
}

/// Take a quoted text that `q` closes into `w`; what follows it.
fn quoted<'a>(after: &'a str, q: char, ps: bool, w: &mut String) -> &'a str {
    let mut chars = after.char_indices().peekable();
    while let Some((i, x)) = chars.next() {
        let next = chars.peek().map(|n| n.1);
        if x == q {
            if ps && next == Some(q) {
                chars.next();
                w.push(q);
                continue;
            }
            return &after[i + x.len_utf8()..];
        }
        match (x, next) {
            ('\\', Some(n)) if q == '"' && !ps && matches!(n, '"' | '\\' | '$' | '`') => {
                chars.next();
                w.push(n);
            }
            ('`', Some(n)) if q == '"' && ps => {
                chars.next();
                w.push(n);
            }
            ('$', _) if q == '"' => w.push(VAR),
            _ => w.push(x),
        }
    }
    ""
}

/// What follows a PowerShell here-string that starts at `after` (the text
/// behind its `@`); `None` when there is none.
fn here_string(after: &str) -> Option<&str> {
    let q = after.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (first, body) = after[1..].split_once('\n')?;
    if !first.trim().is_empty() {
        return None;
    }
    let mut at = 0;
    for l in body.split_inclusive('\n') {
        if l.starts_with(q) && l[1..].starts_with('@') {
            return Some(&body[at + 2..]);
        }
        at += l.len();
    }
    Some("")
}

/// Cut a command into words and marks. `ps`: PowerShell, where a backslash
/// is a letter and the backtick escapes.
fn tokens(cmd: &str, ps: bool) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    let mut word: Option<String> = None;
    // The marks that end the heredocs of this line.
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
                rest = quoted(after, c, ps, word.get_or_insert_default());
                continue;
            }
            '@' if ps && word.is_none() && here_string(after).is_some() => {
                word = Some(OPAQUE.to_string());
                rest = here_string(after).unwrap_or_default();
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
                let next = after.chars().next();
                if let Some(x) = next.filter(|x| !matches!(x, '\r' | '\n')) {
                    word.get_or_insert_default().push(x);
                }
                rest = &after[next.map_or(0, char::len_utf8)..];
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
                    let mut next = 0;
                    for l in rest.split_inclusive('\n') {
                        next += l.len();
                        if l.trim() == mark {
                            break;
                        }
                    }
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
            // `${NAME}`.
            '{' if word.as_ref().is_some_and(|w| w.ends_with(VAR)) => {
                word.get_or_insert_default().push(c);
            }
            // A block, not a word.
            '{' if ps => {
                end_word(&mut word, &mut out, &mut here, &mut waiting);
                out.push(Tok::End);
            }
            '$' => word.get_or_insert_default().push(VAR),
            '*' | '?' | '[' | '{' => word.get_or_insert_default().push(OPAQUE),
            c if c.is_whitespace() => end_word(&mut word, &mut out, &mut here, &mut waiting),
            c => word.get_or_insert_default().push(c),
        }
        rest = after;
    }
    end_word(&mut word, &mut out, &mut here, &mut waiting);
    out.push(Tok::End);
    out
}

pub(crate) fn absolute(p: &str) -> bool {
    let b = p.as_bytes();
    (p.starts_with('/') && !p.starts_with("//"))
        || p == "~"
        || p.starts_with("~/")
        || p.starts_with("~\\")
        || (b.len() > 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'/' | b'\\'))
}

/// True for a network path, in either spelling.
pub(crate) fn network(p: &str) -> bool {
    p.starts_with("//") || p.starts_with("\\\\")
}

/// A character of a file name that is taken as one: letters, digits and
/// marks of any script, and the signs people use in names. A variable, a
/// pattern, a quote or a colon says that the text is something else.
fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || "/\\.-_ +,@~()[]{}'&!".contains(c)
        || (!c.is_ascii() && !c.is_control() && !matches!(c, '\u{201c}'..='\u{201f}'))
}

/// `p` as a path with only plain characters in it, whole: relative ones
/// below `base`. Never a network path, which must not become a local one.
fn plain(p: &str, base: Option<&str>) -> Option<String> {
    path_of(p, base, in_name)
}

/// [`plain`] with the signs `may` stand in a name.
fn path_of(p: &str, base: Option<&str>, may: impl Fn(char) -> bool) -> Option<String> {
    let p = p.trim();
    let abs = absolute(p);
    let body = if abs && p.as_bytes().get(1) == Some(&b':') {
        &p[2..]
    } else {
        p
    };
    let ok = !body.is_empty()
        && p.len() <= MAX_PATH
        && body.chars().all(may)
        && !p.starts_with(['-', '@', '+', ',', '\\', '$', '%'])
        && !network(p);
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

/// A path in typed words: a file with an extension, absolute, below `~`, or
/// with a slash and relative to `base`; or a whole path of a folder at least
/// two levels deep. When its end is `marked`, by quotes say, its name may
/// hold signs that mean something else in a text or a command.
pub(crate) fn typed_path(w: &str, base: Option<&str>, marked: bool) -> Option<String> {
    let may = |c| in_name(c) || (marked && "#;=%$^".contains(c));
    let w = w.trim_end_matches(['/', '\\']);
    let deep = w.matches(['/', '\\']).count() > 1;
    if absolute(w) && (deep || has_extension(w)) {
        path_of(w, None, may)
    } else if has_extension(w) && w.contains(['/', '\\']) {
        path_of(w, base, may)
    } else {
        None
    }
}

/// Words before the program of a statement.
const BEFORE: [&str; 13] = [
    "do", "then", "else", "elif", "if", "while", "until", "sudo", "time", "nohup", "exec",
    "command", "!",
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
/// Their long options without a value of their own.
const TO_LAST_SWITCHES: [&str; 26] = [
    "--",
    "--archive",
    "--backup",
    "--checksum",
    "--compress",
    "--delete",
    "--dereference",
    "--dry-run",
    "--force",
    "--interactive",
    "--no-clobber",
    "--no-dereference",
    "--no-target-directory",
    "--parents",
    "--partial",
    "--preserve",
    "--progress",
    "--quiet",
    "--recursive",
    "--relative",
    "--symbolic",
    "--update",
    "--verbose",
    "-container",
    "-recurse",
    "-verbose",
];
/// Programs whose arguments are all written.
const TO_ALL: [&str; 2] = ["tee", "touch"];
/// Cmdlets that write one path: the value of a path parameter, or the first
/// argument without one. Any other value may be the content.
const TO_PATH: [&str; 5] = [
    "out-file",
    "set-content",
    "add-content",
    "new-item",
    "tee-object",
];
/// Their parameters without a value.
const SWITCHES: [&str; 7] = [
    "-append",
    "-force",
    "-nonewline",
    "-noclobber",
    "-passthru",
    "-confirm",
    "-whatif",
];
/// Options whose value is written.
const OUTPUTS: [&str; 8] = [
    "-o",
    "-out",
    "--output",
    "--out",
    "--outfile",
    "--output-file",
    "-outfile",
    "-destination",
];
/// Programs whose `-o` is something else.
const OTHER_O: [&str; 12] = [
    "grep", "egrep", "fgrep", "rg", "ag", "find", "ssh", "scp", "sftp", "ps", "set", "mount",
];

/// The state of one command as it is read.
struct Reader {
    ps: bool,
    base: Option<String>,
    vars: HashMap<String, String>,
    n: Named,
}

impl Reader {
    fn key(&self, name: &str) -> String {
        if self.ps {
            name.to_lowercase()
        } else {
            name.to_string()
        }
    }

    /// `w` with the variables whose value is known in place; the others
    /// stay marked, and no path is made of them.
    fn expand(&self, w: &str) -> String {
        let mut out = String::new();
        let mut rest = w;
        while let Some(i) = rest.find(VAR) {
            out.push_str(&rest[..i]);
            let after = &rest[i + 1..];
            let (name, next) = match after.strip_prefix('{').and_then(|r| r.split_once('}')) {
                Some(x) => x,
                None => {
                    let env = self.ps
                        && after
                            .get(..4)
                            .is_some_and(|e| e.eq_ignore_ascii_case("env:"));
                    let from = if env { 4 } else { 0 };
                    let end = after[from..]
                        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .map_or(after.len(), |e| e + from);
                    after.split_at(end)
                }
            };
            let key = self.key(name);
            let value = match self.vars.get(&key).map(String::as_str) {
                Some(v) => Some(v),
                None => match key.to_lowercase().as_str() {
                    "home" | "userprofile" | "env:userprofile" | "env:home" => {
                        out.is_empty().then_some("~")
                    }
                    "pwd" => self.base.as_deref().filter(|_| out.is_empty()),
                    // Left out later, as all temporary folders are.
                    "tmpdir" | "temp" | "tmp" | "env:temp" | "env:tmp" => {
                        out.is_empty().then_some("/tmp")
                    }
                    _ => None,
                },
            };
            match value {
                Some(v) => out.push_str(v),
                None => {
                    out.push(VAR);
                    out.push_str(name);
                }
            }
            rest = next;
        }
        out + rest
    }

    /// `w` is written to.
    fn target(&mut self, w: &str) {
        let w = self.expand(w);
        let sink = w.is_empty()
            || w == "-"
            || w.eq_ignore_ascii_case("nul")
            || w.strip_prefix(VAR)
                .is_some_and(|v| v.eq_ignore_ascii_case("null"))
            || ["/dev/", "/proc/", "/sys/"]
                .iter()
                .any(|d| w.starts_with(d));
        if sink {
            return;
        }
        match plain(&w, self.base.as_deref()) {
            Some(p) if !self.n.targets.contains(&p) => self.n.targets.push(p),
            Some(_) => {}
            None => self.n.unresolved += 1,
        }
    }

    /// The same where the form does not say that `w` is a file: only what
    /// looks like one, or would with its variable known.
    fn likely(&mut self, w: &str) {
        let x = self.expand(w);
        if has_extension(&x) || x.contains([VAR, OPAQUE]) {
            self.target(w);
        }
    }

    fn folder(&mut self, w: Option<&str>) -> Option<String> {
        let p = plain(&self.expand(w?), self.base.as_deref())?;
        if !self.n.folders.contains(&p) {
            self.n.folders.push(p.clone());
        }
        Some(p)
    }

    /// The words of a statement that gives a variable its value; false when
    /// it is none.
    fn assigns(&mut self, words: &[String]) -> bool {
        if self.ps {
            let Some(first) = words.first().and_then(|w| w.strip_prefix(VAR)) else {
                return false;
            };
            let joined = words[1..].join("\u{0}");
            let (name, value) = match first.split_once('=') {
                Some((n, v)) if joined.is_empty() => (n, v.to_string()),
                Some((n, "")) => (n, joined),
                Some((n, _)) => (n, OPAQUE.to_string()),
                None => match joined.strip_prefix('=') {
                    Some(v) => (first, v.trim_start_matches('\u{0}').to_string()),
                    None => return false,
                },
            };
            // More than one word is a command: its result is not known.
            let value = if value.contains('\u{0}') {
                OPAQUE.to_string()
            } else {
                self.expand(&value)
            };
            self.vars.insert(self.key(name), value);
            return true;
        }
        let words = match words.first().map(String::as_str) {
            Some("export" | "local" | "readonly" | "declare") => &words[1..],
            _ => words,
        };
        let pairs: Vec<(&str, &str)> = words
            .iter()
            .map_while(|w| w.split_once('=').filter(|(n, _)| is_variable(n)))
            .collect();
        if pairs.is_empty() || pairs.len() < words.len() {
            return false;
        }
        for (n, v) in pairs {
            let v = self.expand(v);
            self.vars.insert(n.to_string(), v);
        }
        true
    }

    /// The target of `cp` and its like. The last value is it only when every
    /// option is known to take none: it may be the value of one, a key.
    fn copied(&mut self, program: &str, args: &[&str], values: &[&str]) {
        let own_t = matches!(program, "cp" | "mv" | "ln" | "install");
        let mut into = None;
        let mut named = None;
        let mut unsure = false;
        for (i, a) in args.iter().enumerate().filter(|(_, a)| a.starts_with('-')) {
            let l = a.to_lowercase();
            let next = args.get(i + 1).copied();
            let short = a[1..].bytes().all(|b| b.is_ascii_alphabetic());
            if l == "-destination" {
                named = next;
            } else if l == "--target-directory" || (own_t && *a == "-t") {
                into = next;
            } else if let Some(v) = a.strip_prefix("--target-directory=") {
                into = Some(v);
            } else {
                let flags = if program == "rsync" {
                    "abcdghiklnopqrtuvxyzACDEHIJKLNOPRSWX"
                } else if program.ends_with("-item") {
                    // A cmdlet's options are words.
                    ""
                } else {
                    "abcdfilnprsuvxCDFHLPRTXZ"
                };
                let known = short && a[1..].chars().all(|c| flags.contains(c))
                    || TO_LAST_SWITCHES.contains(&l.as_str())
                    || SWITCHES.contains(&l.as_str())
                    || matches!(l.as_str(), "-path" | "-literalpath")
                    // Its value is in the same word.
                    || a.split_once(['=', ':']).is_some_and(|(_, v)| !v.is_empty());
                unsure |= !known;
            }
        }
        let last = values
            .last()
            .copied()
            .filter(|_| !unsure && values.len() > 1);
        let Some(to) = into.or(named).or(last) else {
            self.n.unresolved += usize::from(unsure && values.len() > 1);
            return;
        };
        if unsure {
            // Which of the values are its sources is not known either.
            self.target(to);
            return;
        }
        let from: Vec<&str> = values.iter().copied().filter(|v| *v != to).collect();
        // Into a folder: the files keep their names.
        let renamed = from.len() == 1
            && !to.ends_with(['/', '\\', '.'])
            && !has_extension(&self.expand(from[0]));
        if into.is_none() && (has_extension(&self.expand(to)) || renamed) {
            self.target(to);
        } else {
            for v in from {
                self.target(&format!("{}/{}", to.trim_end_matches(['/', '\\']), name(v)));
            }
        }
    }

    /// One statement: its words, and where it redirects to.
    fn statement(&mut self, words: &[String], out: &[String]) {
        for w in out {
            self.target(w);
        }
        if self.assigns(words) {
            return;
        }
        let first = words
            .iter()
            .position(|w| {
                !BEFORE.contains(&w.as_str())
                    && !w.split_once('=').is_some_and(|(n, _)| is_variable(n))
            })
            .unwrap_or(words.len());
        let Some((program, args)) = words[first..].split_first() else {
            return;
        };
        let program = name(program).to_lowercase();
        let program = program.strip_suffix(".exe").unwrap_or(&program);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let values: Vec<&str> = args
            .iter()
            .copied()
            .filter(|a| !a.starts_with('-') && !a.is_empty())
            .collect();
        match program {
            "cd" | "pushd" | "set-location" | "push-location" => {
                // An unknown folder: what follows is relative to nothing
                // known.
                self.base = self.folder(values.first().copied());
                return;
            }
            "popd" | "pop-location" => {
                self.base = None;
                return;
            }
            "for" | "foreach" | "read" => {
                for v in &values {
                    let k = self.key(v.trim_start_matches(VAR));
                    self.vars.remove(&k);
                }
                return;
            }
            // Addresses and keys: nothing but the output file.
            "curl" | "wget" => {
                let (short, long) = if program == "curl" {
                    ('o', "--output")
                } else {
                    ('O', "--output-document")
                };
                for (i, a) in args.iter().enumerate() {
                    let flags = a.strip_prefix('-').and_then(|f| f.strip_suffix(short));
                    let is = *a == long
                        || flags.is_some_and(|f| f.bytes().all(|b| b.is_ascii_alphabetic()));
                    if is && let Some(v) = args.get(i + 1) {
                        self.target(v);
                    } else if let Some(v) = a.strip_prefix(long).and_then(|r| r.strip_prefix('=')) {
                        self.target(v);
                    }
                }
                return;
            }
            "git" => {
                let at = args.iter().position(|a| *a == "-C");
                self.folder(at.and_then(|i| args.get(i + 1).copied()));
            }
            _ => {}
        }
        for (i, a) in args.iter().enumerate() {
            let (option, value) = match a.split_once('=') {
                Some((k, v)) => (k, Some(v)),
                None => (*a, args.get(i + 1).copied()),
            };
            let option = option.to_lowercase();
            if OUTPUTS.contains(&option.as_str())
                && !OTHER_O.contains(&program)
                && !TO_LAST.contains(&program)
                && let Some(v) = value
            {
                self.likely(v);
            }
        }
        if TO_LAST.contains(&program) {
            self.copied(program, &args, &values);
        } else if TO_ALL.contains(&program) {
            for v in values {
                self.likely(v);
            }
        } else if TO_PATH.contains(&program) {
            let mut i = 0;
            let mut path = None;
            while let Some(a) = args.get(i) {
                let l = a.to_lowercase();
                if matches!(l.as_str(), "-path" | "-literalpath" | "-filepath") {
                    path = args.get(i + 1).copied();
                    break;
                }
                if !a.starts_with('-') {
                    path = path.or(Some(a));
                } else if !SWITCHES.contains(&l.as_str()) {
                    i += 1;
                }
                i += 1;
            }
            if let Some(p) = path {
                self.likely(p);
            }
        } else if program == "sed"
            && args
                .iter()
                .any(|a| a.starts_with("-i") || *a == "--in-place")
        {
            // The first value is the script, unless an option gives it.
            let mut script = false;
            let mut files = Vec::new();
            let mut it = args.iter();
            while let Some(a) = it.next() {
                if matches!(*a, "-e" | "-f" | "--expression" | "--file") {
                    script = true;
                    it.next();
                } else if !a.starts_with('-') && !a.is_empty() {
                    files.push(*a);
                }
            }
            for v in files.into_iter().skip(usize::from(!script)) {
                self.likely(v);
            }
        }
    }
}

fn is_variable(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The files `command` writes and the folders it works in, run in `cwd`;
/// `ps` for PowerShell. A pure decision on the strings.
pub(crate) fn named_in(command: &str, cwd: Option<&str>, ps: bool) -> Named {
    let mut end = command.len().min(MAX_COMMAND);
    while !command.is_char_boundary(end) {
        end -= 1;
    }
    let mut r = Reader {
        ps,
        base: cwd.map(str::to_string),
        vars: HashMap::new(),
        n: Named::default(),
    };
    let (mut words, mut out) = (Vec::new(), Vec::new());
    let mut toks = tokens(&command[..end], ps).into_iter().peekable();
    while let Some(t) = toks.next() {
        match t {
            Tok::Word(w) => words.push(w),
            Tok::Out | Tok::In => {
                if let Some(Tok::Word(w)) = toks.next_if(|x| matches!(x, Tok::Word(_)))
                    && t == Tok::Out
                {
                    out.push(w);
                }
            }
            Tok::End => {
                r.statement(&words, &out);
                words.clear();
                out.clear();
            }
        }
    }
    r.n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(c: &str) -> (Vec<String>, usize) {
        let n = named_in(c, Some("/w/app"), false);
        (n.targets, n.unresolved)
    }

    fn ps(c: &str) -> (Vec<String>, usize) {
        let n = named_in(c, Some("C:\\w"), true);
        (n.targets, n.unresolved)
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
            ("cp a.txt \"/my out/\"", vec!["/my out/a.txt"]),
            ("mv old.rs new.rs", vec!["/w/app/new.rs"]),
            ("cp -t /b/out a c", vec!["/b/out/a", "/b/out/c"]),
            ("cp --target-directory=/b/out a.md", vec!["/b/out/a.md"]),
            ("cp -rf --preserve=mode a.md /b/c.md", vec!["/b/c.md"]),
            ("rsync -avt --delete a.md /b/", vec!["/b/a.md"]),
            ("touch x.txt ~/y.txt", vec!["/w/app/x.txt", "~/y.txt"]),
            ("sed -i 's/a/b.c/' src/x.rs", vec!["/w/app/src/x.rs"]),
            ("sed -i '' -e 's/a/b.c/' x.rs", vec!["/w/app/x.rs"]),
            ("cc main.c -o /b/tool.bin", vec!["/b/tool.bin"]),
            ("gen --output=out.json", vec!["/w/app/out.json"]),
            ("plot data.csv -o charts/a.png", vec!["/w/app/charts/a.png"]),
            ("cd /else && echo > f.txt", vec!["/else/f.txt"]),
            (
                "for x in 1 2; do sudo tee b.txt; done",
                vec!["/w/app/b.txt"],
            ),
            (
                "cat > a.md <<'EOF'\ntoken > /secret/x.txt\nEOF\necho > b.md",
                vec!["/w/app/a.md", "/w/app/b.md"],
            ),
            // Names as people write them.
            (
                "echo > '/b/offer (1) [new].pdf'",
                vec!["/b/offer (1) [new].pdf"],
            ),
            (
                "echo > \"/b/Gera\u{308}t & Co.pdf\"",
                vec!["/b/Gera\u{308}t & Co.pdf"],
            ),
            ("echo > /b/a\\ \\(2\\).txt", vec!["/b/a (2).txt"]),
            // Variables of the same command, and the home folder.
            (
                "OUT=/b/my; D=\"$OUT/x\"\necho > \"$D/a.txt\"; cp q.md ${OUT}/",
                vec!["/b/my/x/a.txt", "/b/my/q.md"],
            ),
            ("export O=o.csv && gen --out $O", vec!["/w/app/o.csv"]),
            ("echo > $HOME/n.md", vec!["~/n.md"]),
        ] {
            assert_eq!(sh(cmd).0, want, "{cmd}");
        }
    }

    #[test]
    fn a_target_whose_path_is_not_known_is_counted() {
        for (cmd, n) in [
            ("cd \"$X\" && echo > f.txt", 1),
            ("echo > \"$X/f.txt\"", 1),
            ("echo > '$HOME/f.txt'", 1),
            ("cp *.txt /out/", 1),
            ("for f in a b; do cp $f /out/; done", 1),
            ("echo > $(date).txt", 1),
            ("echo > //host/share/a.txt", 1),
            ("cp a.txt '\\\\host\\share\\'", 1),
            ("cp a.txt /b/c.txt --context ab/cd.ef1", 1),
            ("rsync -e ab/cd.ef1 a.txt /b/", 1),
            ("cd //host/share && echo > a.txt", 1),
            ("run > /dev/null 2>&1", 0),
            ("curl -s https://h/x -o -", 0),
        ] {
            assert_eq!(sh(cmd), (vec![], n), "{cmd}");
        }
        assert_eq!(ps("Set-Content \\\\host\\share\\a.txt x"), (vec![], 1));
        assert_eq!(ps("run > $null"), (vec![], 0));
        // The value of an option is no target.
        assert_eq!(
            ps("Copy-Item a.txt D:\\b\\c.txt -Credential ab/cd.ef1"),
            (vec![], 1)
        );
        assert_eq!(
            ps("Copy-Item a.txt D:\\b\\c.txt -Cr ab/cd.ef1"),
            (vec![], 1)
        );
        assert_eq!(
            ps("Move-Item a.txt -Credential ab/cd.ef1 -Destination D:\\b\\c.txt").0,
            ["D:\\b\\c.txt"]
        );
        assert_eq!(
            ps("Copy-Item -Path a.txt -Destination D:\\b\\c.txt -Force -Recurse").0,
            ["D:\\b\\c.txt"]
        );
    }

    #[test]
    fn nothing_that_may_be_a_secret_is_a_path() {
        for cmd in [
            "python tools/gen.py --in=data/a.csv X=/k/y.txt",
            "python - <<'EOF'\nopen('/w/out.csv','w')\nEOF",
            "login --password=ab/cd.ef1",
            "login --password ab/cd.ef1",
            "curl https://user:pw@host/x/y.html",
            "curl -O https://host/reset/ab.cd1",
            "curl -H 'X: ab/cd.ef1' -d @k/s.txt -u a:b/c.d1 https://h/p",
            "wget --password=a/b.c1 https://h/p.zip",
            "TOKEN=abc/def.txt run",
            "TOKEN=abc/def.txt",
            "sed -i 's/PASS/ab/cd.ef1'",
            "grep -o 'ab/cd.ef1' x",
            "run <<< ab/cd.ef1",
            "echo 'ab/cd.ef1'",
            "cat /etc/a.conf",
        ] {
            assert_eq!(sh(cmd), (vec![], 0), "{cmd}");
        }
        assert_eq!(
            sh("curl -sSLo a.zip https://u:p@h/z.zip").0,
            ["/w/app/a.zip"]
        );
        assert_eq!(sh("wget -qO a.zip https://h/z.zip").0, ["/w/app/a.zip"]);
        for (cmd, want) in [
            (
                "Set-Content -Path a.md -Value 'ab/cd.ef1' -Encoding utf8",
                "C:\\w/a.md",
            ),
            ("Set-Content -Value 'ab/cd.ef1' -Force a.md", "C:\\w/a.md"),
            ("@'\nab/cd.ef1 > k.txt\n'@ | Set-Content a.md", "C:\\w/a.md"),
            (
                "Out-File a.md -InputObject @\"\nSet-Content ab/cd.ef1\n\"@",
                "C:\\w/a.md",
            ),
        ] {
            assert_eq!(ps(cmd), (vec![want.to_string()], 0), "{cmd}");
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
        for (cmd, want) in [
            (
                "$Out = 'C:\\my dir'; Copy-Item a.txt \"$out\\b.txt\"",
                "C:\\my dir\\b.txt",
            ),
            ("$o='x.csv'; gen --out $o", "C:\\w/x.csv"),
            ("1..2 | % { Set-Content c.txt $_ }", "C:\\w/c.txt"),
            (
                "Copy-Item 'it''s.txt' \"$env:USERPROFILE\\d e\\\"",
                "~\\d e/it's.txt",
            ),
        ] {
            assert_eq!(ps(cmd).0, [want], "{cmd}");
        }
        assert_eq!(ps("$o = Join-Path a b; Set-Content $o 1"), (vec![], 1));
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
            "@'\n",
            "@\"",
            "$",
            "${",
            "$\u{e4} = \u{e4}",
            "$env:",
            "$en\u{e4}",
        ] {
            named_in(c, None, false);
            named_in(c, None, true);
        }
    }
}
