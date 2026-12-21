//! Count the pages of a PDF by rule, so a claim of `read: full` can be held
//! against the file (docs/COVERAGE.md, "Reading coverage").
//!
//! **The rule for a number.** The counter gives a page count only when it
//! read every object it needed and nothing in the file could hold a newer
//! page tree it did not read. It answers "page count not determined", with
//! the reason, when:
//! - the file is encrypted (a trailer names `/Encrypt`);
//! - any object stream cannot be read (a filter other than Flate, decode
//!   parameters, damaged data, over the inflate budget): it may hold a newer
//!   catalog or page tree;
//! - an object of the catalog or the page tree has a definition whose body
//!   does not parse, or a revision has no trailer the counter found (more
//!   `startxref` than trailers and cross-reference streams);
//! - the page tree loops, is deeper than 64, lacks `/Kids` or `/Type`, or
//!   its leaves are not exactly the root's `/Count`;
//! - the work for the whole file passes its budget (bytes scanned and
//!   tokens read, eight times the file size plus 16 MB) or all object
//!   streams together inflate to more than 256 MB.
//!
//! The later definition of an object wins (incremental updates); stream
//! data is skipped, so bytes inside a stream are never taken for an object
//! or a trailer.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Largest file read to count pages.
pub const MAX_PDF_BYTES: u64 = 256 * 1024 * 1024;
/// Largest total of inflated object stream data in one file.
const MAX_INFLATED_TOTAL: usize = 256 * 1024 * 1024;
/// Deepest page tree walked.
const MAX_TREE_DEPTH: usize = 64;
/// Most page tree nodes visited.
const MAX_NODES: usize = 2_000_000;

/// The pages of a file, or why they could not be counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageCount {
    Pages(u32),
    NotDetermined(String),
}

/// True when `name` ends in `.pdf` (any case).
pub fn is_pdf_name(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        && name.contains('.')
}

/// Count the pages of the PDF at `path`. Only reads.
pub fn pdf_page_count(path: &Path) -> PageCount {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > MAX_PDF_BYTES => {
            return PageCount::NotDetermined(format!(
                "the file is larger than {} MB",
                MAX_PDF_BYTES / 1024 / 1024
            ));
        }
        Ok(_) => {}
        Err(e) => return PageCount::NotDetermined(format!("cannot read the file: {e}")),
    }
    match std::fs::read(path) {
        Ok(bytes) => match count_pages(&bytes) {
            Ok(n) => PageCount::Pages(n),
            Err(e) => PageCount::NotDetermined(e),
        },
        Err(e) => PageCount::NotDetermined(format!("cannot read the file: {e}")),
    }
}

/// The work one count may do: bytes scanned and tokens read, and bytes
/// inflated. Once a budget is spent every step stops at once and the count
/// is not determined.
struct Work {
    left: Cell<u64>,
    inflate_left: Cell<usize>,
    over: Cell<bool>,
}

impl Work {
    fn new(work: u64, inflate: usize) -> Self {
        Work {
            left: Cell::new(work),
            inflate_left: Cell::new(inflate),
            over: Cell::new(false),
        }
    }

    /// Spend `n`; false (and over for good) when the budget is gone.
    fn spend(&self, n: usize) -> bool {
        let n = u64::try_from(n).unwrap_or(u64::MAX);
        match self.left.get().checked_sub(n) {
            Some(l) if !self.over.get() => {
                self.left.set(l);
                true
            }
            _ => {
                self.over.set(true);
                false
            }
        }
    }

    fn is_over(&self) -> bool {
        self.over.get()
    }
}

/// A PDF object, as far as the page tree needs it.
#[derive(Debug, Clone, PartialEq)]
enum Obj {
    Int(i64),
    Name(Vec<u8>),
    Ref(u32),
    Array(Vec<Obj>),
    Dict(Vec<(Vec<u8>, Obj)>),
    Other,
}

impl Obj {
    fn get(&self, key: &[u8]) -> Option<&Obj> {
        match self {
            Obj::Dict(d) => d.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn is_name(&self, name: &[u8]) -> bool {
        matches!(self, Obj::Name(n) if n == name)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Int(i64),
    Name(Vec<u8>),
    DictStart,
    DictEnd,
    ArrStart,
    ArrEnd,
    Word(Vec<u8>),
    Other,
}

fn is_white(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0)
}

fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// Tokens from the start of `b` until `stream`, `endobj` or the end; at
/// most `limit` tokens. The bytes read are spent from `work`.
fn tokens(b: &[u8], limit: usize, work: &Work) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() && out.len() < limit {
        let c = b[i];
        if is_white(c) {
            i += 1;
        } else if c == b'%' {
            while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                i += 1;
            }
        } else if b[i..].starts_with(b"<<") {
            out.push(Tok::DictStart);
            i += 2;
        } else if b[i..].starts_with(b">>") {
            out.push(Tok::DictEnd);
            i += 2;
        } else if c == b'[' {
            out.push(Tok::ArrStart);
            i += 1;
        } else if c == b']' {
            out.push(Tok::ArrEnd);
            i += 1;
        } else if c == b'(' {
            // A literal string: balanced parentheses, backslash escapes.
            let mut depth = 0usize;
            while i < b.len() {
                match b[i] {
                    b'\\' => i += 1,
                    b'(' => depth += 1,
                    b')' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            i += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            out.push(Tok::Other);
        } else if c == b'<' {
            while i < b.len() && b[i] != b'>' {
                i += 1;
            }
            i += 1;
            out.push(Tok::Other);
        } else if c == b'/' {
            let s = i + 1;
            i += 1;
            while i < b.len() && !is_white(b[i]) && !is_delim(b[i]) {
                i += 1;
            }
            out.push(Tok::Name(b[s..i].to_vec()));
        } else {
            let s = i;
            while i < b.len() && !is_white(b[i]) && !is_delim(b[i]) {
                i += 1;
            }
            if i == s {
                // A stray delimiter (`)`, `>`, `{`, `}`).
                i += 1;
                out.push(Tok::Other);
                continue;
            }
            let w = &b[s..i];
            if w == b"stream" || w == b"endobj" {
                break;
            }
            match std::str::from_utf8(w)
                .ok()
                .and_then(|t| t.parse::<i64>().ok())
            {
                Some(n) => out.push(Tok::Int(n)),
                None => out.push(Tok::Word(w.to_vec())),
            }
        }
    }
    if !work.spend(i.min(b.len()) + out.len()) {
        return Vec::new();
    }
    out
}

/// Parse one value from `t[*i..]`; `depth` guards nesting.
fn value(t: &[Tok], i: &mut usize, depth: usize) -> Option<Obj> {
    if depth > 64 {
        return None;
    }
    let tok = t.get(*i)?.clone();
    *i += 1;
    Some(match tok {
        Tok::Int(n) => {
            if let (Some(Tok::Int(_)), Some(Tok::Word(r))) = (t.get(*i), t.get(*i + 1))
                && r == b"R"
            {
                *i += 2;
                match u32::try_from(n) {
                    Ok(n) => Obj::Ref(n),
                    Err(_) => Obj::Other,
                }
            } else {
                Obj::Int(n)
            }
        }
        Tok::Name(n) => Obj::Name(n),
        Tok::ArrStart => {
            let mut items = Vec::new();
            while !matches!(t.get(*i), Some(Tok::ArrEnd) | None) {
                items.push(value(t, i, depth + 1)?);
            }
            *i += 1;
            Obj::Array(items)
        }
        Tok::DictStart => {
            let mut items = Vec::new();
            loop {
                match t.get(*i) {
                    Some(Tok::DictEnd) => {
                        *i += 1;
                        break;
                    }
                    Some(Tok::Name(k)) => {
                        let k = k.clone();
                        *i += 1;
                        let v = value(t, i, depth + 1)?;
                        items.push((k, v));
                    }
                    _ => return None,
                }
            }
            Obj::Dict(items)
        }
        _ => Obj::Other,
    })
}

/// The first object of `b`.
fn parse_obj(b: &[u8], work: &Work) -> Option<Obj> {
    let t = tokens(b, 1_000_000, work);
    let mut i = 0;
    value(&t, &mut i, 0)
}

/// The first `needle` in `hay` at or after `from`; the bytes looked at are
/// spent from `work`.
fn find(hay: &[u8], needle: &[u8], from: usize, work: &Work) -> Option<usize> {
    if from >= hay.len() || needle.is_empty() || work.is_over() {
        return None;
    }
    let found = hay[from..].windows(needle.len()).position(|w| w == needle);
    let scanned = found.map_or(hay.len() - from, |p| p + needle.len());
    if !work.spend(scanned) {
        return None;
    }
    found.map(|p| p + from)
}

/// The next `needle` at or after `from`, remembered: the scan moves only
/// forward, so asking again for an earlier `from` costs nothing.
struct Next<'a> {
    needle: &'a [u8],
    /// Where the last search started and what it found (`None`: nothing
    /// up to the end).
    last: Option<(usize, Option<usize>)>,
}

impl Next<'_> {
    fn at(&mut self, hay: &[u8], from: usize, work: &Work) -> Option<usize> {
        if let Some((start, found)) = self.last
            && start <= from
            && found.is_none_or(|f| f >= from)
        {
            return found;
        }
        let found = find(hay, self.needle, from, work);
        self.last = Some((from, found));
        found
    }
}

/// Read `<num> <gen> obj` ending right before `at` (where `obj` starts).
fn header_before(b: &[u8], at: usize) -> Option<u32> {
    let mut j = at;
    let skip_white = |j: &mut usize| {
        let s = *j;
        while *j > 0 && s - *j < 64 && is_white(b[*j - 1]) {
            *j -= 1;
        }
        *j < s
    };
    let digits = |j: &mut usize| {
        let e = *j;
        while *j > 0 && e - *j < 12 && b[*j - 1].is_ascii_digit() {
            *j -= 1;
        }
        (*j < e).then(|| &b[*j..e])
    };
    if !skip_white(&mut j) {
        return None;
    }
    digits(&mut j)?;
    if !skip_white(&mut j) {
        return None;
    }
    let num = digits(&mut j)?;
    if j > 0 && !is_white(b[j - 1]) && !is_delim(b[j - 1]) {
        return None;
    }
    std::str::from_utf8(num).ok()?.parse().ok()
}

/// The data of the stream that follows the dictionary of an object body
/// starting at `body`: from after `stream` and its line end, `/Length` long
/// when that is a direct number that ends at `endstream`, else up to the
/// next `endstream`. Returns the data range and the end of `endstream`.
fn stream_range(
    b: &[u8],
    body: usize,
    end: usize,
    dict: &Obj,
    endstream: &mut Next<'_>,
    work: &Work,
) -> Option<(usize, usize, usize)> {
    let kw = find(&b[..end], b"stream", body, work)?;
    let mut s = kw + b"stream".len();
    if b.get(s) == Some(&b'\r') {
        s += 1;
    }
    if b.get(s) == Some(&b'\n') {
        s += 1;
    }
    if let Some(Obj::Int(n)) = dict.get(b"Length")
        && let Ok(n) = usize::try_from(*n)
        && let Some(e) = s.checked_add(n)
        && e <= b.len()
    {
        let mut k = e;
        while k < b.len() && k - e < 64 && is_white(b[k]) {
            k += 1;
        }
        if b[k..].starts_with(b"endstream") {
            return Some((s, e, k + b"endstream".len()));
        }
    }
    let k = endstream.at(b, s, work)?;
    let mut e = k;
    while e > s && matches!(b[e - 1], b'\r' | b'\n') {
        e -= 1;
    }
    Some((s, e, k + b"endstream".len()))
}

/// Every object of the file: plain ones by scanning (stream data skipped,
/// so bytes inside a stream are never taken for an object), and those in
/// flate-compressed object streams. A later definition wins.
struct Objects {
    /// Object number -> (position in the file, dictionary or value).
    objs: HashMap<u32, (usize, Obj)>,
    /// Object number -> position of the latest definition whose body did
    /// not parse.
    broken: HashMap<u32, usize>,
    /// Position and dictionary of every trailer and cross-reference stream.
    trailers: Vec<(usize, Obj)>,
    /// How many `startxref` lie outside stream data: one per revision.
    startxrefs: usize,
    /// Why an object stream could not be read, if one could not.
    unread_streams: Vec<String>,
}

fn collect(b: &[u8], work: &Work) -> Objects {
    let mut out = Objects {
        objs: HashMap::new(),
        broken: HashMap::new(),
        trailers: Vec::new(),
        startxrefs: 0,
        unread_streams: Vec::new(),
    };
    let mut streams: Vec<(usize, Obj, usize, usize)> = Vec::new();
    // Stream data ranges: no trailer or `startxref` is read inside them.
    let mut data_ranges: Vec<(usize, usize)> = Vec::new();
    let mut endobj = Next {
        needle: b"endobj",
        last: None,
    };
    let mut endstream = Next {
        needle: b"endstream",
        last: None,
    };
    let mut pos = 0;
    while let Some(at) = find(b, b"obj", pos, work) {
        pos = at + 3;
        let after = b.get(at + 3).copied();
        if after.is_some_and(|c| !is_white(c) && !is_delim(c)) {
            continue;
        }
        let Some(num) = header_before(b, at) else {
            continue;
        };
        let body = at + 3;
        let end = endobj.at(b, body, work).unwrap_or(b.len());
        let Some(obj) = parse_obj(&b[body..end], work) else {
            out.broken.insert(num, at);
            continue;
        };
        // Skip stream data: its bytes are never read as objects.
        // The `stream` keyword follows the dictionary before the first
        // `endobj` (which may lie inside the data that follows).
        if matches!(obj, Obj::Dict(_))
            && let Some((s, e, after_stream)) =
                stream_range(b, body, end, &obj, &mut endstream, work)
        {
            if obj.get(b"Type").is_some_and(|t| t.is_name(b"ObjStm")) {
                streams.push((at, obj.clone(), s, e));
            }
            if obj.get(b"Type").is_some_and(|t| t.is_name(b"XRef")) {
                out.trailers.push((at, obj.clone()));
            }
            data_ranges.push((s, e));
            pos = after_stream;
        } else {
            pos = end;
        }
        out.objs.insert(num, (at, obj));
    }
    let inside = |p: usize| data_ranges.iter().any(|(s, e)| *s <= p && p < *e);
    let mut tpos = 0;
    while let Some(at) = find(b, b"trailer", tpos, work) {
        tpos = at + 7;
        if inside(at) {
            continue;
        }
        let tail = &b[at + 7..b.len().min(at + 7 + 64 * 1024)];
        if let Some(d @ Obj::Dict(_)) = parse_obj(tail, work) {
            out.trailers.push((at, d));
        }
    }
    let mut spos = 0;
    while let Some(at) = find(b, b"startxref", spos, work) {
        spos = at + 9;
        if !inside(at) {
            out.startxrefs += 1;
        }
    }
    out.trailers.sort_by_key(|(p, _)| *p);
    for (at, dict, s, e) in streams {
        match object_stream(&b[s..e], &dict, work) {
            Ok(items) => {
                for (num, obj) in items {
                    let newer = out.objs.get(&num).is_none_or(|(p, _)| *p < at);
                    if newer {
                        out.objs.insert(num, (at, obj));
                    }
                }
            }
            Err(why) => out.unread_streams.push(why),
        }
    }
    out
}

/// The objects of one object stream.
fn object_stream(data: &[u8], dict: &Obj, work: &Work) -> Result<Vec<(u32, Obj)>, String> {
    let flate = match dict.get(b"Filter") {
        None => false,
        Some(f) if f.is_name(b"FlateDecode") => true,
        Some(Obj::Array(a)) if a.len() == 1 && a[0].is_name(b"FlateDecode") => true,
        Some(_) => return Err("an object stream uses a filter other than Flate".into()),
    };
    if dict.get(b"DecodeParms").is_some() {
        return Err("an object stream uses decode parameters".into());
    }
    let inflated;
    let data =
        if flate {
            let limit = work.inflate_left.get();
            inflated = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, limit)
                .map_err(|e| match e.status {
                    miniz_oxide::inflate::TINFLStatus::HasMoreOutput => {
                        "the object streams inflate to more than the limit".to_string()
                    }
                    _ => {
                        "an object stream could not be inflated (encrypted or damaged)".to_string()
                    }
                })?;
            work.inflate_left.set(limit - inflated.len());
            &inflated[..]
        } else {
            data
        };
    let n = match dict.get(b"N") {
        Some(Obj::Int(n)) => usize::try_from(*n).map_err(|_| "bad /N")?,
        _ => return Err("an object stream has no /N".into()),
    };
    let first = match dict.get(b"First") {
        Some(Obj::Int(n)) => usize::try_from(*n).map_err(|_| "bad /First")?,
        _ => return Err("an object stream has no /First".into()),
    };
    let head = tokens(
        data.get(..first).unwrap_or(data),
        n.saturating_mul(2).saturating_add(1),
        work,
    );
    let mut pairs = Vec::new();
    for c in head.chunks(2).take(n) {
        match c {
            [Tok::Int(num), Tok::Int(off)] => {
                let num = u32::try_from(*num).map_err(|_| "bad object number")?;
                let off = usize::try_from(*off).map_err(|_| "bad offset")?;
                pairs.push((num, first.saturating_add(off)));
            }
            _ => return Err("an object stream's header does not parse".into()),
        }
    }
    let mut out = Vec::new();
    for (k, (num, s)) in pairs.iter().enumerate() {
        let e = pairs.get(k + 1).map_or(data.len(), |p| p.1).min(data.len());
        if *s < e
            && let Some(o) = parse_obj(&data[*s..e], work)
        {
            out.push((*num, o));
        } else {
            return Err(format!("object {num} of an object stream does not parse"));
        }
    }
    Ok(out)
}

/// Count the pages of the PDF in `b`: the root page node's `/Count`,
/// confirmed by a walk of the tree, under the rule of the module docs.
pub fn count_pages(b: &[u8]) -> Result<u32, String> {
    let work = u64::try_from(b.len())
        .unwrap_or(u64::MAX)
        .saturating_mul(8)
        .saturating_add(16 * 1024 * 1024);
    count_pages_within(b, &Work::new(work, MAX_INFLATED_TOTAL))
}

fn count_pages_within(b: &[u8], work: &Work) -> Result<u32, String> {
    let over = || "the file takes more work to read than allowed".to_string();
    let head = &b[..b.len().min(1024)];
    if find(head, b"%PDF-", 0, work).is_none() {
        return Err("the file is not a PDF".into());
    }
    let objs = collect(b, work);
    if work.is_over() {
        return Err(over());
    }
    if let Some(why) = objs.unread_streams.first() {
        return Err(format!("{why}; it may hold a newer page tree"));
    }
    if objs
        .trailers
        .iter()
        .any(|(_, d)| d.get(b"Encrypt").is_some())
    {
        return Err("the file is encrypted".into());
    }
    if objs.startxrefs > objs.trailers.len() {
        return Err(format!(
            "the file has {} revisions but {} trailers were found",
            objs.startxrefs,
            objs.trailers.len()
        ));
    }
    let root = objs
        .trailers
        .iter()
        .rev()
        .find_map(|(_, d)| match d.get(b"Root") {
            Some(Obj::Ref(n)) => Some(*n),
            _ => None,
        })
        .ok_or("no document catalog found")?;
    // An object is read only when no later definition of it failed to parse.
    let get = |n: u32| -> Result<&Obj, String> {
        let (at, o) = objs
            .objs
            .get(&n)
            .ok_or("an object of the page tree is missing")?;
        if objs.broken.get(&n).is_some_and(|b| b > at) {
            return Err(format!(
                "object {n} has a newer definition that does not parse"
            ));
        }
        Ok(o)
    };
    let catalog = get(root)?;
    let Some(Obj::Ref(pages)) = catalog.get(b"Pages") else {
        return Err("the catalog names no page tree".into());
    };
    let tree = get(*pages)?;
    let Some(Obj::Int(count)) = tree.get(b"Count") else {
        return Err("the page tree gives no direct /Count".into());
    };
    let count = u32::try_from(*count).map_err(|_| "the page tree's /Count is not a count")?;
    // Walk the tree: the leaves must be exactly /Count pages.
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack: Vec<(u32, usize)> = vec![(*pages, 0)];
    let mut leaves: u64 = 0;
    while let Some((n, depth)) = stack.pop() {
        if depth > MAX_TREE_DEPTH || seen.len() > MAX_NODES || !seen.insert(n) {
            return Err("the page tree loops or is too deep".into());
        }
        let node = get(n)?;
        match node.get(b"Type") {
            Some(t) if t.is_name(b"Page") => leaves += 1,
            Some(t) if t.is_name(b"Pages") => match node.get(b"Kids") {
                Some(Obj::Array(kids)) => {
                    for k in kids {
                        match k {
                            Obj::Ref(r) => stack.push((*r, depth + 1)),
                            _ => return Err("a page tree node has a direct kid".into()),
                        }
                    }
                }
                _ => return Err("a page tree node has no /Kids array".into()),
            },
            _ => return Err("a page tree node has no /Type".into()),
        }
    }
    if leaves != u64::from(count) {
        return Err(format!(
            "the page tree says {count} pages but holds {leaves}"
        ));
    }
    Ok(count)
}

/// A minimal synthetic PDF with `pages` pages, for tests: plain objects, or
/// with every object but the catalog in a flate-compressed object stream
/// and a cross-reference stream (`compressed`). Byte offsets in the xref
/// table are not exact; the counter does not need them.
#[cfg(test)]
pub(crate) fn synthetic_pdf(pages: u32, compressed: bool) -> Vec<u8> {
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs: Vec<(u32, String)> = vec![(
        2,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            kids.join(" ")
        ),
    )];
    for i in 0..pages {
        objs.push((
            3 + i,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << >> >> /Contents (page {}) >>",
                i + 1
            ),
        ));
    }
    let mut out =
        b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n"
            .to_vec();
    if compressed {
        let mut head = String::new();
        let mut body = String::new();
        for (n, o) in &objs {
            head.push_str(&format!("{n} {} ", body.len()));
            body.push_str(o);
            body.push('\n');
        }
        let raw = format!("{head}\n{body}");
        let first = head.len() + 1;
        let z = miniz_oxide::deflate::compress_to_vec_zlib(raw.as_bytes(), 6);
        let n = objs.len();
        let num = 3 + pages;
        out.extend_from_slice(
            format!("{num} 0 obj\n<< /Type /ObjStm /N {n} /First {first} /Filter /FlateDecode /Length {} >>\nstream\n", z.len()).as_bytes(),
        );
        out.extend_from_slice(&z);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out.extend_from_slice(
            format!(
                "{} 0 obj\n<< /Type /XRef /Size {} /Root 1 0 R /W [1 2 1] /Length 0 >>\nstream\n\nendstream\nendobj\nstartxref\n0\n%%EOF\n",
                num + 1,
                num + 2
            )
            .as_bytes(),
        );
    } else {
        for (n, o) in &objs {
            out.extend_from_slice(format!("{n} 0 obj\n{o}\nendobj\n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "xref\n0 {}\ntrailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n0\n%%EOF\n",
                pages + 3,
                pages + 3
            )
            .as_bytes(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos_of(hay: &[u8], needle: &[u8]) -> usize {
        hay.windows(needle.len()).position(|w| w == needle).unwrap()
    }

    /// An object stream holding `body` (one object, number `num`) under
    /// `filter`, as object `at`.
    fn objstm(at: u32, num: u32, body: &str, filter: &str, data: Option<Vec<u8>>) -> Vec<u8> {
        let raw = format!("{num} 0\n{body}\n");
        let first = format!("{num} 0\n").len();
        let data =
            data.unwrap_or_else(|| miniz_oxide::deflate::compress_to_vec_zlib(raw.as_bytes(), 6));
        let mut out = format!(
            "{at} 0 obj\n<< /Type /ObjStm /N 1 /First {first} {filter} /Length {} >>\nstream\n",
            data.len()
        )
        .into_bytes();
        out.extend_from_slice(&data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out
    }

    #[test]
    fn plain_and_compressed_page_trees_are_counted() {
        for n in [1, 2, 5, 12] {
            assert_eq!(count_pages(&synthetic_pdf(n, false)), Ok(n), "plain {n}");
            assert_eq!(
                count_pages(&synthetic_pdf(n, true)),
                Ok(n),
                "compressed {n}"
            );
        }
    }

    /// An incremental update that removes a page: the later page tree wins.
    #[test]
    fn the_latest_definition_wins() {
        let mut b = synthetic_pdf(3, false);
        b.extend_from_slice(
            b"2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\ntrailer\n<< /Size 6 /Root 1 0 R /Prev 0 >>\nstartxref\n0\n%%EOF\n",
        );
        assert_eq!(count_pages(&b), Ok(2));
        // The same update inside a readable object stream wins too.
        let mut c = synthetic_pdf(3, false);
        c.extend_from_slice(&objstm(
            40,
            2,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "/Filter /FlateDecode",
            None,
        ));
        c.extend_from_slice(b"trailer\n<< /Size 41 /Root 1 0 R /Prev 0 >>\nstartxref\n0\n%%EOF\n");
        assert_eq!(count_pages(&c), Ok(1));
    }

    /// Bytes inside a stream that look like an object or a trailer are not
    /// taken for one.
    #[test]
    fn stream_data_is_skipped() {
        let mut b = synthetic_pdf(2, false);
        let fake = b"2 0 obj << /Type /Pages /Kids [] /Count 9 >> endobj trailer << /Encrypt 5 0 R >> startxref";
        let pos = pos_of(&b, b"xref");
        let mut insert = format!("90 0 obj\n<< /Length {} >>\nstream\n", fake.len()).into_bytes();
        insert.extend_from_slice(fake);
        insert.extend_from_slice(b"\nendstream\nendobj\n");
        b.splice(pos..pos, insert);
        assert_eq!(count_pages(&b), Ok(2));
    }

    /// An object stream the counter cannot read may hold the newer page
    /// tree: no number, never the count of the older tree.
    #[test]
    fn an_unreadable_stream_holding_the_newer_tree_gives_no_number() {
        let newer = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
        for (filter, data, why) in [
            (
                "/Filter /LZWDecode",
                Some(b"\x80\x0b\x60".to_vec()),
                "other than Flate",
            ),
            (
                "/Filter /FlateDecode /DecodeParms << /Predictor 12 >>",
                None,
                "decode parameters",
            ),
            (
                "/Filter /FlateDecode",
                Some(vec![0xff; 32]),
                "could not be inflated",
            ),
        ] {
            let mut b = synthetic_pdf(3, false);
            b.extend_from_slice(&objstm(40, 2, newer, filter, data));
            b.extend_from_slice(
                b"trailer\n<< /Size 41 /Root 1 0 R /Prev 0 >>\nstartxref\n0\n%%EOF\n",
            );
            let e = count_pages(&b).unwrap_err();
            assert!(e.contains(why) && e.contains("newer page tree"), "{e}");
        }
        // An encrypted file, and an update whose trailer was not found.
        let enc = String::from_utf8_lossy(&synthetic_pdf(3, false))
            .replace("/Root 1 0 R", "/Root 1 0 R /Encrypt 9 0 R");
        assert!(
            count_pages(enc.as_bytes())
                .unwrap_err()
                .contains("encrypted")
        );
        let mut torn = synthetic_pdf(3, false);
        torn.extend_from_slice(
            b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\nxref\n0 1\nstartxref\n0\n%%EOF\n",
        );
        let e = count_pages(&torn).unwrap_err();
        assert!(e.contains("2 revisions but 1 trailers"), "{e}");
        // A newer definition of a tree object that does not parse.
        let mut broken = synthetic_pdf(3, false);
        broken.extend_from_slice(
            b"2 0 obj\n<< /Type /Pages /Kids [3 0 R >>\nendobj\ntrailer\n<< /Root 1 0 R >>\nstartxref\n0\n%%EOF\n",
        );
        let e = count_pages(&broken).unwrap_err();
        assert!(e.contains("does not parse"), "{e}");
    }

    /// `obj` again and again, each body unparsable and no `endobj`: every
    /// body would be read to the end of the file; the work budget ends it.
    #[test]
    fn the_quadratic_obj_case_ends_within_the_budget() {
        let mut b = b"%PDF-1.7\n".to_vec();
        for _ in 0..200_000 {
            b.extend_from_slice(b"1 0 obj << ");
        }
        // The proof is the refusal itself: the work budget ended the read
        // (no wall-clock bound, which a loaded runner would break).
        let e = count_pages(&b).unwrap_err();
        assert!(e.contains("more work"), "{e}");
        // The same with `trailer`.
        let mut t = synthetic_pdf(1, false);
        for _ in 0..200_000 {
            t.extend_from_slice(b"trailer << ");
        }
        assert!(count_pages(&t).is_err());
    }

    /// Many small streams that each inflate a lot: one budget for all.
    #[test]
    fn many_small_bombs_share_one_inflate_budget() {
        let mut b = synthetic_pdf(2, false);
        let pos = pos_of(&b, b"xref");
        let mut bombs = Vec::new();
        let pad = " ".repeat(1024 * 1024);
        for i in 0..8 {
            bombs.extend_from_slice(&objstm(
                100 + i,
                200 + i,
                &format!("<< /Pad ({pad}) >>"),
                "/Filter /FlateDecode",
                None,
            ));
        }
        assert!(bombs.len() < 100_000, "each stream is small");
        b.splice(pos..pos, bombs);
        assert_eq!(count_pages(&b), Ok(2), "within the default budget");
        let e = count_pages_within(&b, &Work::new(u64::MAX, 4 * 1024 * 1024)).unwrap_err();
        assert!(e.contains("more than the limit"), "{e}");
        let e = count_pages_within(&b, &Work::new(1024 * 1024, usize::MAX)).unwrap_err();
        assert!(e.contains("more work"), "{e}");
    }

    #[test]
    fn a_cyclic_tree_and_a_wrong_count_give_no_number() {
        let b = synthetic_pdf(3, false);
        let looped = String::from_utf8_lossy(&b).replace("/Kids [3 0 R", "/Kids [2 0 R");
        assert!(
            count_pages(looped.as_bytes())
                .unwrap_err()
                .contains("loops")
        );
        // A kid that points back to an inner node.
        let mut inner = synthetic_pdf(2, false);
        let pos = pos_of(&inner, b"xref");
        inner.splice(
            pos..pos,
            b"9 0 obj\n<< /Type /Pages /Kids [9 0 R] /Count 0 >>\nendobj\n".to_vec(),
        );
        let inner = String::from_utf8_lossy(&inner).replace("/Kids [3 0 R", "/Kids [9 0 R 3 0 R");
        assert!(count_pages(inner.as_bytes()).unwrap_err().contains("loops"));
        let lying = String::from_utf8_lossy(&b).replace("/Count 3", "/Count 4");
        assert!(
            count_pages(lying.as_bytes())
                .unwrap_err()
                .contains("says 4 pages but holds 3")
        );
    }

    #[test]
    fn what_cannot_be_counted_is_not_guessed() {
        assert!(count_pages(b"hello").unwrap_err().contains("not a PDF"));
        let b = synthetic_pdf(3, false);
        // A damaged object stream.
        let mut z = synthetic_pdf(3, true);
        let at = pos_of(&z, b"stream\n") + 10;
        for x in &mut z[at..at + 8] {
            *x = 0xff;
        }
        let e = count_pages(&z).unwrap_err();
        assert!(e.contains("could not be inflated"), "{e}");
        // No catalog.
        let headless = String::from_utf8_lossy(&b).replace("/Root 1 0 R", "");
        assert!(
            count_pages(headless.as_bytes())
                .unwrap_err()
                .contains("no document catalog")
        );
    }

    #[test]
    fn files_are_counted_from_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("five.pdf");
        std::fs::write(&p, synthetic_pdf(5, true)).unwrap();
        assert_eq!(pdf_page_count(&p), PageCount::Pages(5));
        let missing = pdf_page_count(&tmp.path().join("none.pdf"));
        assert!(matches!(missing, PageCount::NotDetermined(w) if w.contains("cannot read")));
        assert!(is_pdf_name("scan.PDF") && !is_pdf_name("pdf") && !is_pdf_name("a.jpg"));
    }
}
