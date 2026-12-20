//! Booking ids as shown and as given back.
//!
//! A booking id is the SHA-256 of its identifying fields (64 hex digits),
//! a hyphen and its ordinal among identical rows (`<hash>-<n>`). It is shown
//! as the first ten hex digits and the ordinal (`3f9a0c11d2-0`), lengthened
//! until no other stored booking shows the same. Every command that takes a
//! booking id takes the full id, the shown form or any unique prefix of
//! either; an ambiguous one is refused naming the candidates.
//!
//! Output shows the shortened form only for ids the store holds and only
//! where a renderer put an id ([`mark`]): never inside a payee, a purpose,
//! a raw line or a document. JSON keeps the full `id` and adds `short_id`.

use std::collections::HashMap;

use crate::error::{BankError, Result};

/// Hex digits shown at least.
pub const SHORT_HEX: usize = 10;
/// Shortest prefix accepted.
pub const MIN_PREFIX: usize = 4;
/// Most candidates an ambiguous prefix names.
const MAX_CANDIDATES: usize = 5;

/// The hash part and the ordinal of an id; an id without an ordinal is all
/// hash.
fn parts(id: &str) -> (&str, Option<&str>) {
    match id.rsplit_once('-') {
        Some((h, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => (h, Some(n)),
        _ => (id, None),
    }
}

/// The shown form of every id in `ids`: the first [`SHORT_HEX`] hex digits
/// and the ordinal, with more digits while another id shows the same.
pub fn short_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> HashMap<String, String> {
    let ids: Vec<&str> = ids.into_iter().collect();
    let mut by_ordinal: HashMap<Option<&str>, Vec<&str>> = HashMap::new();
    for id in &ids {
        let (h, n) = parts(id);
        by_ordinal.entry(n).or_default().push(h);
    }
    let mut out = HashMap::new();
    for id in ids {
        let (h, n) = parts(id);
        let others = by_ordinal.get(&n).map_or(&[][..], Vec::as_slice);
        let mut len = SHORT_HEX.min(h.len());
        while len < h.len()
            && others
                .iter()
                .filter(|o| **o != h)
                .any(|o| o.get(..len) == h.get(..len))
        {
            len += 1;
        }
        let head = h.get(..len).unwrap_or(h);
        let shown = match n {
            Some(n) => format!("{head}-{n}"),
            None => head.to_string(),
        };
        out.insert(id.to_string(), shown);
    }
    out
}

/// True when `given` names `id`: equal, a prefix of it, or a prefix of its
/// hash with its ordinal (`3f9a0c11d2-0`).
fn names(given: &str, id: &str) -> bool {
    if id.starts_with(given) {
        return true;
    }
    let (gh, gn) = parts(given);
    let (h, n) = parts(id);
    gn.is_some() && gn == n && h.starts_with(gh)
}

/// The one id among `ids` that `given` names (the full id, its shown form or
/// a unique prefix of either, case ignored). Refused when it is shorter than
/// [`MIN_PREFIX`], names none, or names several (with up to five of them in
/// their shown form).
pub fn resolve<'a>(given: &str, ids: impl IntoIterator<Item = &'a str>) -> Result<String> {
    let given = given.trim().to_lowercase();
    if given.chars().count() < MIN_PREFIX {
        return Err(BankError::Refused(format!(
            "booking id {given:?} is too short; give at least {MIN_PREFIX} characters"
        )));
    }
    let ids: Vec<&str> = ids.into_iter().collect();
    if let Some(id) = ids.iter().find(|id| **id == given) {
        return Ok((*id).to_string());
    }
    let mut found: Vec<&str> = ids.iter().copied().filter(|id| names(&given, id)).collect();
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [one] => Ok((*one).to_string()),
        [] => Err(BankError::Refused(format!(
            "no stored booking id starts with {given}"
        ))),
        many => {
            let shown = short_ids(ids.iter().copied());
            let listed: Vec<String> = many
                .iter()
                .take(MAX_CANDIDATES)
                .map(|id| shown.get(*id).cloned().unwrap_or_else(|| (*id).to_string()))
                .collect();
            let more = many.len().saturating_sub(MAX_CANDIDATES);
            Err(BankError::Refused(format!(
                "{given} names {} bookings: {}{}; give more characters",
                many.len(),
                listed.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            )))
        }
    }
}

/// The full booking ids in `text`: 64 hex digits, a hyphen and digits, not
/// inside a longer run of hex digits.
fn full_ids(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_hexdigit() || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < b.len() && b[j].is_ascii_hexdigit() {
            j += 1;
        }
        if j - i == 64 && j + 1 < b.len() && b[j] == b'-' && b[j + 1].is_ascii_digit() {
            let mut k = j + 1;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            out.push((i, k));
            i = k;
        } else {
            i = j.max(i + 1);
        }
    }
    out
}

/// Opens a booking id in an id position of text output ([`mark`]).
pub const MARK_OPEN: char = '\u{E000}';
/// Closes it.
pub const MARK_CLOSE: char = '\u{E001}';

/// `id` marked as a booking id in an id position of text output: the
/// output step ([`show`]) shows it in its shown form if the store holds
/// it. Text that is not marked (a payee, a purpose, a raw line) is never
/// rewritten.
pub fn mark(id: &str) -> String {
    format!("{MARK_OPEN}{id}{MARK_CLOSE}")
}

/// `text` with every marked id in its shown form when `shown` holds it
/// (else as it is) and the marks removed. Nothing else changes.
pub fn show_marked(text: &str, shown: &HashMap<String, String>) -> String {
    if !text.contains(MARK_OPEN) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(MARK_OPEN) {
        out.push_str(&rest[..at]);
        let after = &rest[at + MARK_OPEN.len_utf8()..];
        match after.find(MARK_CLOSE) {
            Some(end) => {
                let id = &after[..end];
                out.push_str(shown.get(id).map_or(id, String::as_str));
                rest = &after[end + MARK_CLOSE.len_utf8()..];
            }
            None => {
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `v` with a `short_id` beside every `id` that is a booking id `shown`
/// holds, and the marked ids in its strings shown. No value is replaced:
/// whatever parses the JSON keeps every full id.
pub fn add_short_ids(v: &mut serde_json::Value, shown: &HashMap<String, String>) {
    use serde_json::Value;
    match v {
        Value::Object(map) => {
            let short = map
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| shown.get(id))
                .cloned();
            for (_, x) in map.iter_mut() {
                add_short_ids(x, shown);
            }
            if let Some(s) = short {
                map.entry("short_id").or_insert(Value::String(s));
            }
        }
        Value::Array(items) => {
            for x in items {
                add_short_ids(x, shown);
            }
        }
        Value::String(s) if s.contains(MARK_OPEN) => *s = show_marked(s, shown),
        _ => {}
    }
}

/// A command's output as shown: JSON gets a `short_id` beside each stored
/// booking `id` ([`add_short_ids`]); text gets its marked ids in their
/// shown form ([`show_marked`]). Only ids the store holds are shortened,
/// only in id positions.
pub fn show(output: &str, shown: &HashMap<String, String>) -> String {
    let t = output.trim_start();
    if (t.starts_with('{') || t.starts_with('['))
        && let Ok(mut v) = serde_json::from_str::<serde_json::Value>(output)
    {
        add_short_ids(&mut v, shown);
        let pretty = output.trim_end().contains('\n');
        let body = if pretty {
            serde_json::to_string_pretty(&v)
        } else {
            serde_json::to_string(&v)
        };
        if let Ok(mut body) = body {
            if output.ends_with('\n') {
                body.push('\n');
            }
            return body;
        }
    }
    show_marked(output, shown)
}

/// True when `output` may need [`show`]: it holds a mark or a full id.
pub fn needs_showing(output: &str) -> bool {
    output.contains(MARK_OPEN) || has_full_id(output)
}

/// True when `text` holds a full booking id.
pub fn has_full_id(text: &str) -> bool {
    !full_ids(text).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(head: &str, n: u32) -> String {
        format!("{head:0<64}-{n}")
    }

    #[test]
    fn shown_ids_are_ten_hex_digits_and_the_ordinal_lengthened_until_unique() {
        let a = id("3f9a0c11d2aa", 0);
        let b = id("3f9a0c11d2bb", 0);
        let c = id("3f9a0c11d2aa", 1);
        let d = id("77", 0);
        let ids = [a.as_str(), b.as_str(), c.as_str(), d.as_str()];
        let s = short_ids(ids);
        assert_eq!(s[&a], "3f9a0c11d2a-0");
        assert_eq!(s[&b], "3f9a0c11d2b-0");
        // Another ordinal: ten digits are enough.
        assert_eq!(s[&c], "3f9a0c11d2-1");
        assert_eq!(s[&d], "7700000000-0");
    }

    #[test]
    fn the_full_id_its_shown_form_or_a_unique_prefix_resolves() {
        let a = id("3f9a0c11d2aa", 0);
        let b = id("3f9a0c11d2bb", 0);
        let c = id("77", 0);
        let ids = [a.as_str(), b.as_str(), c.as_str()];
        assert_eq!(resolve(&a, ids).unwrap(), a);
        assert_eq!(resolve("3F9A0C11D2A-0", ids).unwrap(), a);
        assert_eq!(resolve("3f9a0c11d2b", ids).unwrap(), b);
        assert_eq!(resolve("7700", ids).unwrap(), c);
        assert_eq!(resolve("7700000000-0", ids).unwrap(), c);
        let e = resolve("3f9a", ids).unwrap_err().to_string();
        assert!(
            e.contains("3f9a names 2 bookings: 3f9a0c11d2a-0, 3f9a0c11d2b-0; give more characters"),
            "{e}"
        );
        assert!(
            resolve("abc", ids)
                .unwrap_err()
                .to_string()
                .contains("too short")
        );
        assert!(
            resolve("ffff", ids)
                .unwrap_err()
                .to_string()
                .contains("no stored booking id starts with ffff")
        );
        // Another ordinal is another booking.
        assert!(resolve("7700000000-1", ids).is_err());
    }

    /// Reviewer's case (item 9): only marked ids the store holds are
    /// shortened; an id-shaped token in a purpose or in a document's text
    /// stays as it is, and JSON keeps the full id beside `short_id`.
    #[test]
    fn only_stored_ids_in_id_positions_are_shortened() {
        let a = id("3f9a0c11d2aa", 0);
        let b = id("3f9a0c11d2bb", 12);
        let shown = short_ids([a.as_str()]);
        let text = format!(
            "retired {}; purpose \"Ref {a}\"; twin of {}, sha {}",
            mark(&a),
            mark(&b),
            "c".repeat(64)
        );
        assert!(needs_showing(&text));
        assert_eq!(
            show(&text, &shown),
            format!(
                "retired 3f9a0c11d2-0; purpose \"Ref {a}\"; twin of {b}, sha {}",
                "c".repeat(64)
            )
        );
        // A document's text with an id in it: nothing changes.
        let doc = format!("Buchung {a} laut Auszug");
        assert_eq!(show(&doc, &shown), doc);
        assert!(!has_full_id("no ids here, abc-1"));
        assert!(has_full_id(&doc));
        // JSON: the full id stays, short_id is added, marks in sentences
        // are shown.
        let json = format!(
            "{{\n  \"id\": \"{a}\",\n  \"purpose\": \"{a}\",\n  \"note\": \"retired {}\",\n  \"other\": {{\"id\": \"{b}\"}}\n}}\n",
            mark(&a)
        );
        let v: serde_json::Value = serde_json::from_str(&show(&json, &shown)).unwrap();
        assert_eq!(v["id"], a.as_str());
        assert_eq!(v["short_id"], "3f9a0c11d2-0");
        assert_eq!(v["purpose"], a.as_str());
        assert_eq!(v["note"], "retired 3f9a0c11d2-0");
        assert!(v["other"].get("short_id").is_none());
        // An unclosed mark is dropped, the rest kept.
        assert_eq!(show_marked(&format!("x {MARK_OPEN}y"), &shown), "x y");
    }
}
