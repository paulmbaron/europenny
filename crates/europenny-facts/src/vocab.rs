//! The controlled vocabulary: subject types, document types and fact keys with
//! their kinds, cadences, meanings and aliases.
//!
//! The standard set is two embedded packs (`packs/core.toml`, `packs/de.toml`).
//! A data folder may add to it or override it with `_europenny/vocab.toml`. The
//! vocabulary is a default, never a fence: keys and types outside it stay
//! allowed. It only decides which written names mean the same thing (aliases)
//! and what kind of value a known key holds.
//!
//! # File format
//! ```toml
//! [subject_types]
//! pension = { meaning = "Private pension plan", aliases = ["rente"] }
//! [document_types]
//! letter = { aliases = ["brief"] }
//! [keys]
//! monthly_rate = { aliases = ["rate_per_month"] }
//! pension_payout = { kind = "money", cadence = "monthly", types = ["pension"], meaning = "Monthly pension" }
//! ```
//! An entry for a name that already exists changes only the fields it gives;
//! `aliases` are added to the existing ones. A new key needs `kind` and
//! `meaning`, a new type needs `meaning`. A key without `types` belongs to
//! every subject type.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use crate::model::Scope;

/// The generic pack, English names.
pub const CORE_PACK: &str = include_str!("../packs/core.toml");
/// German instruments and German aliases.
pub const DE_PACK: &str = include_str!("../packs/de.toml");
/// Where a data folder keeps its own vocabulary, relative to the data folder.
pub const USER_VOCAB_FILE: &str = "_europenny/vocab.toml";

/// A vocabulary file that cannot be used, with the file and, where known, the line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("vocabulary file {file}{}: {message}", line.map(|l| format!(", line {l}")).unwrap_or_default())]
pub struct VocabError {
    pub file: String,
    pub line: Option<usize>,
    pub message: String,
}

/// What kind of value a key holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum KeyKind {
    /// An amount with a currency unit (`EUR`, `ct/kWh`).
    Money,
    /// An ISO date.
    Date,
    /// A span of time with a unit (`3 months`).
    Duration,
    /// A number with an optional unit (km, GB, kWh).
    Count,
    Percent,
    Text,
    /// `true` or `false`.
    Flag,
    /// A number or code that identifies something; usually in `refs` under the same name.
    Identifier,
    /// One of a fixed set of classes (tax class, no-claims class): another
    /// class is a contradiction, unlike other words for the same thing.
    Class,
}

impl KeyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyKind::Money => "money",
            KeyKind::Date => "date",
            KeyKind::Duration => "duration",
            KeyKind::Count => "count",
            KeyKind::Percent => "percent",
            KeyKind::Text => "text",
            KeyKind::Flag => "flag",
            KeyKind::Identifier => "identifier",
            KeyKind::Class => "class",
        }
    }
}

impl fmt::Display for KeyKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How often a money key falls due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Cadence {
    Monthly,
    Quarterly,
    Yearly,
    OneOff,
}

impl Cadence {
    pub fn as_str(self) -> &'static str {
        match self {
            Cadence::Monthly => "monthly",
            Cadence::Quarterly => "quarterly",
            Cadence::Yearly => "yearly",
            Cadence::OneOff => "one_off",
        }
    }

    /// Monthly, quarterly and yearly; not one-off.
    pub fn is_recurring(self) -> bool {
        !matches!(self, Cadence::OneOff)
    }
}

impl fmt::Display for Cadence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A subject type or a document type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeDef {
    pub name: String,
    pub meaning: String,
    pub aliases: Vec<String>,
}

/// A fact key of the vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyDef {
    pub key: String,
    pub kind: KeyKind,
    pub cadence: Option<Cadence>,
    pub meaning: String,
    /// The subject types the key belongs to; empty means every type.
    pub types: Vec<String>,
    pub aliases: Vec<String>,
    /// `subject` for a standing term, `document` for a value true only for one document.
    pub scope: Scope,
}

impl KeyDef {
    /// True for a key of every subject type.
    pub fn is_generic(&self) -> bool {
        self.types.is_empty()
    }

    /// True when the key belongs to subject type `t` (generic keys belong to all).
    pub fn applies_to(&self, t: &str) -> bool {
        self.is_generic() || self.types.iter().any(|x| x == t)
    }
}

/// How a written key reads in the vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reading", rename_all = "snake_case")]
#[non_exhaustive]
pub enum KeyReading {
    /// A key of the vocabulary, written as such.
    Standard,
    /// An alias; the fact is read as `canonical`.
    Alias { canonical: String },
    /// An alias of several keys, because the subject type is not given.
    Ambiguous { candidates: Vec<String> },
    /// Not in the vocabulary. Allowed.
    Unknown,
}

/// How a written subject type or document type reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reading", rename_all = "snake_case")]
#[non_exhaustive]
pub enum TypeReading {
    Standard,
    Alias {
        canonical: String,
    },
    /// Not in the standard list. Allowed.
    Freeform,
}

impl TypeReading {
    /// The name to use: the canonical one for an alias, else `written` itself.
    pub fn name(&self, written: &str) -> String {
        match self {
            TypeReading::Alias { canonical } => canonical.clone(),
            _ => written.to_string(),
        }
    }
}

/// Subject types, document types and keys, merged from the packs and the data folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Vocabulary {
    subject_types: Vec<TypeDef>,
    document_types: Vec<TypeDef>,
    keys: Vec<KeyDef>,
    /// The files merged, in order (`packs/core.toml`, `packs/de.toml`, then the data folder's file).
    sources: Vec<String>,
}

// ---------------------------------------------------------------------------
// File parsing and merging

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileDoc {
    #[serde(default)]
    subject_types: BTreeMap<String, TypeEntry>,
    #[serde(default)]
    document_types: BTreeMap<String, TypeEntry>,
    #[serde(default)]
    keys: BTreeMap<String, KeyEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeEntry {
    meaning: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyEntry {
    kind: Option<KeyKind>,
    cadence: Option<Cadence>,
    meaning: Option<String>,
    types: Option<Vec<String>>,
    scope: Option<Scope>,
    #[serde(default)]
    aliases: Vec<String>,
}

/// 1-based line of byte `offset` in `text`.
fn line_at(text: &str, offset: usize) -> usize {
    text.get(..offset.min(text.len()))
        .map(|s| s.matches('\n').count() + 1)
        .unwrap_or(1)
}

/// The line where `name` is defined inside table `table`, if it can be found:
/// `name = ...` below `[table]`, or a `[table.name]` header.
fn line_of(text: &str, table: &str, name: &str) -> Option<usize> {
    let mut in_table = false;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with('[') {
            let header = line.trim_start_matches('[').trim_end_matches(']').trim();
            if header == format!("{table}.{name}") {
                return Some(i + 1);
            }
            in_table = header == table;
            continue;
        }
        if in_table
            && let Some((k, _)) = line.split_once('=')
            && k.trim().trim_matches('"') == name
        {
            return Some(i + 1);
        }
    }
    None
}

/// `lowercase_snake`: a lowercase ASCII letter, then lowercase letters, digits and `_`.
pub fn is_lowercase_snake(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !s.ends_with('_')
        && !s.contains("__")
}

struct Merge<'a> {
    file: &'a str,
    text: &'a str,
}

impl Merge<'_> {
    fn err(&self, table: &str, name: &str, message: String) -> VocabError {
        VocabError {
            file: self.file.to_string(),
            line: line_of(self.text, table, name),
            message,
        }
    }
}

fn merge_types(
    m: &Merge<'_>,
    table: &str,
    into: &mut Vec<TypeDef>,
    entries: BTreeMap<String, TypeEntry>,
) -> Result<(), VocabError> {
    for (name, e) in entries {
        if !is_lowercase_snake(&name) {
            return Err(m.err(table, &name, format!("`{name}` is not lowercase_snake")));
        }
        let meaning = e.meaning.map(|s| s.trim().to_string());
        match into.iter_mut().find(|t| t.name == name) {
            Some(t) => {
                if let Some(mn) = meaning {
                    t.meaning = mn;
                }
                add_aliases(&mut t.aliases, e.aliases);
            }
            None => {
                let Some(meaning) = meaning.filter(|s| !s.is_empty()) else {
                    return Err(m.err(
                        table,
                        &name,
                        format!("new type `{name}` needs a `meaning`"),
                    ));
                };
                let mut aliases = Vec::new();
                add_aliases(&mut aliases, e.aliases);
                into.push(TypeDef {
                    name,
                    meaning,
                    aliases,
                });
            }
        }
    }
    Ok(())
}

fn add_aliases(into: &mut Vec<String>, more: Vec<String>) {
    for a in more {
        let a = a.trim().to_string();
        if !into.contains(&a) {
            into.push(a);
        }
    }
}

fn merge_keys(
    m: &Merge<'_>,
    into: &mut Vec<KeyDef>,
    entries: BTreeMap<String, KeyEntry>,
) -> Result<(), VocabError> {
    for (name, e) in entries {
        if !is_lowercase_snake(&name) {
            return Err(m.err("keys", &name, format!("`{name}` is not lowercase_snake")));
        }
        let meaning = e.meaning.map(|s| s.trim().to_string());
        match into.iter_mut().find(|k| k.key == name) {
            Some(k) => {
                if let Some(kind) = e.kind {
                    k.kind = kind;
                }
                if e.cadence.is_some() {
                    k.cadence = e.cadence;
                }
                if let Some(mn) = meaning {
                    k.meaning = mn;
                }
                if let Some(s) = e.scope {
                    k.scope = s;
                }
                if let Some(t) = e.types {
                    k.types = t;
                }
                add_aliases(&mut k.aliases, e.aliases);
            }
            None => {
                let Some(kind) = e.kind else {
                    return Err(m.err("keys", &name, format!("new key `{name}` needs a `kind`")));
                };
                let Some(meaning) = meaning.filter(|s| !s.is_empty()) else {
                    return Err(m.err(
                        "keys",
                        &name,
                        format!("new key `{name}` needs a `meaning`"),
                    ));
                };
                let mut aliases = Vec::new();
                add_aliases(&mut aliases, e.aliases);
                into.push(KeyDef {
                    key: name,
                    kind,
                    cadence: e.cadence,
                    meaning,
                    types: e.types.unwrap_or_default(),
                    scope: e.scope.unwrap_or_default(),
                    aliases,
                });
            }
        }
    }
    Ok(())
}

impl Vocabulary {
    /// A vocabulary with nothing in it: every key and type reads as unknown.
    pub fn empty() -> Self {
        Vocabulary {
            subject_types: Vec::new(),
            document_types: Vec::new(),
            keys: Vec::new(),
            sources: Vec::new(),
        }
    }

    /// The embedded standard set: `packs/core.toml` and `packs/de.toml`.
    pub fn standard() -> Result<Self, VocabError> {
        let mut v = Vocabulary::empty();
        v.merge_text("packs/core.toml", CORE_PACK)?;
        v.merge_text("packs/de.toml", DE_PACK)?;
        v.validate("packs/de.toml", DE_PACK)?;
        Ok(v)
    }

    /// The standard set plus `<data>/_europenny/vocab.toml` when that file exists.
    pub fn load(data_dir: &Path) -> Result<Self, VocabError> {
        let mut v = Vocabulary::standard()?;
        let path = USER_VOCAB_FILE
            .split('/')
            .fold(data_dir.to_path_buf(), |p, s| p.join(s));
        if path.exists() && !path.is_file() {
            return Err(VocabError {
                file: USER_VOCAB_FILE.to_string(),
                line: None,
                message:
                    "is not a file (a folder or something else has that name); remove or rename it"
                        .to_string(),
            });
        }
        if path.is_file() {
            let text = std::fs::read_to_string(&path).map_err(|e| VocabError {
                file: USER_VOCAB_FILE.to_string(),
                line: None,
                message: format!("cannot read: {e}"),
            })?;
            v.merge_text(USER_VOCAB_FILE, &text)?;
            v.validate(USER_VOCAB_FILE, &text)?;
        }
        Ok(v)
    }

    /// Merge one vocabulary file given as text; `file` names it in errors.
    /// Call [`Vocabulary::validate`] afterwards.
    pub fn merge_text(&mut self, file: &str, text: &str) -> Result<(), VocabError> {
        let doc: FileDoc = toml::from_str(text).map_err(|e| VocabError {
            file: file.to_string(),
            line: e.span().map(|s| line_at(text, s.start)),
            message: e.message().trim().to_string(),
        })?;
        let m = Merge { file, text };
        merge_types(
            &m,
            "subject_types",
            &mut self.subject_types,
            doc.subject_types,
        )?;
        merge_types(
            &m,
            "document_types",
            &mut self.document_types,
            doc.document_types,
        )?;
        merge_keys(&m, &mut self.keys, doc.keys)?;
        self.subject_types.sort_by(|a, b| a.name.cmp(&b.name));
        self.document_types.sort_by(|a, b| a.name.cmp(&b.name));
        self.keys.sort_by(|a, b| a.key.cmp(&b.key));
        self.sources.push(file.to_string());
        Ok(())
    }

    /// The rules a merged vocabulary must keep. `file` and `text` are the last
    /// file merged; errors point into it where the name can be found there.
    ///
    /// * every alias is `lowercase_snake` and is not itself a key or type name;
    /// * an alias stands for one subject type, one document type, and within
    ///   each subject type for one key;
    /// * a key's `types` are subject types of the vocabulary;
    /// * meanings are one line.
    pub fn validate(&self, file: &str, text: &str) -> Result<(), VocabError> {
        let m = Merge { file, text };
        for (table, list) in [
            ("subject_types", &self.subject_types),
            ("document_types", &self.document_types),
        ] {
            let names: BTreeSet<&str> = list.iter().map(|t| t.name.as_str()).collect();
            let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
            for t in list.iter() {
                if t.meaning.contains('\n') {
                    return Err(m.err(
                        table,
                        &t.name,
                        format!("the meaning of `{}` must be one line", t.name),
                    ));
                }
                for a in &t.aliases {
                    if !is_lowercase_snake(a) {
                        return Err(m.err(
                            table,
                            &t.name,
                            format!("alias `{a}` of `{}` is not lowercase_snake", t.name),
                        ));
                    }
                    if names.contains(a.as_str()) {
                        return Err(m.err(
                            table,
                            &t.name,
                            format!("alias `{a}` of `{}` is itself a type name", t.name),
                        ));
                    }
                    if let Some(other) = seen.insert(a, &t.name)
                        && other != t.name
                    {
                        return Err(m.err(
                            table,
                            &t.name,
                            format!("alias `{a}` is claimed by `{other}` and `{}`", t.name),
                        ));
                    }
                }
            }
        }
        let type_names: BTreeSet<&str> =
            self.subject_types.iter().map(|t| t.name.as_str()).collect();
        let key_names: BTreeSet<&str> = self.keys.iter().map(|k| k.key.as_str()).collect();
        let all_type_names: BTreeSet<&str> = self
            .subject_types
            .iter()
            .chain(&self.document_types)
            .map(|t| t.name.as_str())
            .collect();
        for k in &self.keys {
            if k.meaning.contains('\n') {
                return Err(m.err(
                    "keys",
                    &k.key,
                    format!("the meaning of `{}` must be one line", k.key),
                ));
            }
            for t in &k.types {
                if !type_names.contains(t.as_str()) {
                    return Err(m.err(
                        "keys",
                        &k.key,
                        format!("key `{}` names subject type `{t}`, which is not defined; add it under [subject_types]", k.key),
                    ));
                }
            }
            for a in &k.aliases {
                if !is_lowercase_snake(a) {
                    return Err(m.err(
                        "keys",
                        &k.key,
                        format!("alias `{a}` of `{}` is not lowercase_snake", k.key),
                    ));
                }
                if key_names.contains(a.as_str()) {
                    return Err(m.err(
                        "keys",
                        &k.key,
                        format!("alias `{a}` of `{}` is itself a key", k.key),
                    ));
                }
                if all_type_names.contains(a.as_str()) {
                    return Err(m.err(
                        "keys",
                        &k.key,
                        format!(
                            "alias `{a}` of `{}` is the name of a subject or document type",
                            k.key
                        ),
                    ));
                }
            }
        }
        // Within one subject type, an alias stands for one key.
        for t in &self.subject_types {
            let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
            for k in self.keys.iter().filter(|k| k.applies_to(&t.name)) {
                for a in &k.aliases {
                    if let Some(other) = seen.insert(a, &k.key)
                        && other != k.key
                    {
                        return Err(m.err(
                            "keys",
                            &k.key,
                            format!("alias `{a}` stands for both `{other}` and `{}` in subject type `{}`", k.key, t.name),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn subject_types(&self) -> &[TypeDef] {
        &self.subject_types
    }

    pub fn document_types(&self) -> &[TypeDef] {
        &self.document_types
    }

    pub fn keys(&self) -> &[KeyDef] {
        &self.keys
    }

    /// The files merged, in order.
    pub fn sources(&self) -> &[String] {
        &self.sources
    }

    /// The key definition of a canonical key name.
    pub fn key(&self, name: &str) -> Option<&KeyDef> {
        self.keys.iter().find(|k| k.key == name)
    }

    /// True for a subject type of the vocabulary (canonical name).
    pub fn is_subject_type(&self, name: &str) -> bool {
        self.subject_types.iter().any(|t| t.name == name)
    }

    /// The keys that are candidates for `subject_type`: every key when it is
    /// `None`; the generic keys plus the type's own for a known type; only the
    /// generic keys for a freeform type.
    pub fn keys_for(&self, subject_type: Option<&str>) -> Vec<&KeyDef> {
        match subject_type {
            None => self.keys.iter().collect(),
            Some(t) if self.is_subject_type(t) => {
                self.keys.iter().filter(|k| k.applies_to(t)).collect()
            }
            Some(_) => self.keys.iter().filter(|k| k.is_generic()).collect(),
        }
    }

    /// Read a written key. A canonical key name is always standard, whatever
    /// the subject type; aliases are looked up among [`Vocabulary::keys_for`].
    pub fn read_key(&self, key: &str, subject_type: Option<&str>) -> KeyReading {
        if self.key(key).is_some() {
            return KeyReading::Standard;
        }
        let hits: Vec<String> = self
            .keys_for(subject_type)
            .into_iter()
            .filter(|k| k.aliases.iter().any(|a| a == key))
            .map(|k| k.key.clone())
            .collect();
        match hits.len() {
            0 => KeyReading::Unknown,
            1 => KeyReading::Alias {
                canonical: hits.into_iter().next().unwrap_or_default(),
            },
            _ => KeyReading::Ambiguous { candidates: hits },
        }
    }

    /// The name a written key is compared under: the canonical key for an
    /// alias, else the key as written.
    pub fn canonical_key(&self, key: &str, subject_type: Option<&str>) -> String {
        match self.read_key(key, subject_type) {
            KeyReading::Alias { canonical } => canonical,
            _ => key.to_string(),
        }
    }

    fn read_type(list: &[TypeDef], written: &str) -> TypeReading {
        let w = written.trim().to_lowercase();
        if list.iter().any(|t| t.name == w) {
            return TypeReading::Standard;
        }
        match list.iter().find(|t| t.aliases.contains(&w)) {
            Some(t) => TypeReading::Alias {
                canonical: t.name.clone(),
            },
            None => TypeReading::Freeform,
        }
    }

    /// The scope of a fact: the fact's own `scope` when given, else the
    /// vocabulary key's (`canonical` is the name the fact is compared under),
    /// else `document` for a key outside the vocabulary on an invoice,
    /// payslip, statement or settlement, and `subject` otherwise.
    pub fn scope_of(&self, canonical: &str, given: Option<Scope>, doc_type: Option<&str>) -> Scope {
        if let Some(s) = given {
            return s;
        }
        if let Some(k) = self.key(canonical) {
            return k.scope;
        }
        if self.per_document_type(doc_type).is_some() {
            Scope::Document
        } else {
            Scope::Subject
        }
    }

    /// The canonical document type when it makes keys outside the
    /// vocabulary per-document by default: invoice, payslip, statement or
    /// settlement (also written as an alias of one).
    pub fn per_document_type(&self, doc_type: Option<&str>) -> Option<String> {
        let t = doc_type?;
        let name = self.read_document_type(t).name(&t.trim().to_lowercase());
        matches!(
            name.as_str(),
            "invoice" | "payslip" | "statement" | "settlement"
        )
        .then_some(name)
    }

    /// Read a written subject type (case-insensitive).
    pub fn read_subject_type(&self, written: &str) -> TypeReading {
        Self::read_type(&self.subject_types, written)
    }

    /// Read a written document type (case-insensitive).
    pub fn read_document_type(&self, written: &str) -> TypeReading {
        Self::read_type(&self.document_types, written)
    }

    /// Up to `max` canonical keys close to `key`, best first: keys whose
    /// aliases contain it exactly (in any subject type), then by similarity of
    /// the key or one of its aliases. Candidates are [`Vocabulary::keys_for`].
    pub fn suggest_keys(&self, key: &str, subject_type: Option<&str>, max: usize) -> Vec<String> {
        let mut scored: Vec<(u32, &str)> = Vec::new();
        for k in &self.keys {
            if k.aliases.iter().any(|a| a == key) {
                scored.push((1000, &k.key));
            }
        }
        for k in self.keys_for(subject_type) {
            if scored.iter().any(|(_, n)| *n == k.key) {
                continue;
            }
            let best = std::iter::once(k.key.as_str())
                .chain(k.aliases.iter().map(String::as_str))
                .map(|n| similarity(key, n))
                .max()
                .unwrap_or(0);
            if best >= 60 {
                scored.push((best, &k.key));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        scored
            .into_iter()
            .take(max)
            .map(|(_, n)| n.to_string())
            .collect()
    }

    fn suggest_types(list: &[TypeDef], written: &str, max: usize) -> Vec<String> {
        let w = written.trim().to_lowercase();
        let mut scored: Vec<(u32, &str)> = list
            .iter()
            .filter_map(|t| {
                let best = std::iter::once(t.name.as_str())
                    .chain(t.aliases.iter().map(String::as_str))
                    .map(|n| similarity(&w, n))
                    .max()
                    .unwrap_or(0);
                (best >= 60).then_some((best, t.name.as_str()))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        scored
            .into_iter()
            .take(max)
            .map(|(_, n)| n.to_string())
            .collect()
    }

    /// Up to `max` standard subject types close to `written`.
    pub fn suggest_subject_types(&self, written: &str, max: usize) -> Vec<String> {
        Self::suggest_types(&self.subject_types, written, max)
    }

    /// Up to `max` standard document types close to `written`.
    pub fn suggest_document_types(&self, written: &str, max: usize) -> Vec<String> {
        Self::suggest_types(&self.document_types, written, max)
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Similarity of two names, 0 to 100: the best of edit distance, shared
/// `_`-separated words and containment.
fn similarity(a: &str, b: &str) -> u32 {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let longest = a.chars().count().max(b.chars().count());
    let edit = 100 - (levenshtein(a, b) * 100 / longest).min(100);
    let wa: BTreeSet<&str> = a.split('_').filter(|w| w.len() > 1).collect();
    let wb: BTreeSet<&str> = b.split('_').filter(|w| w.len() > 1).collect();
    let shared = wa.intersection(&wb).count();
    let union = wa.union(&wb).count().max(1);
    let words = (shared * 100 / union) as u32;
    let contains = if a.len() >= 4 && b.len() >= 4 && (a.contains(b) || b.contains(a)) {
        70
    } else {
        0
    };
    (edit as u32).max(words).max(contains)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn std_vocab() -> Vocabulary {
        Vocabulary::standard().expect("standard vocabulary")
    }

    #[derive(Debug, Deserialize)]
    struct RawDoc {
        #[serde(default)]
        keys: BTreeMap<String, toml::Value>,
    }

    #[test]
    fn embedded_packs_are_valid() {
        let v = std_vocab();
        assert_eq!(v.sources(), ["packs/core.toml", "packs/de.toml"]);
        assert_eq!(v.subject_types().len(), 14);
        assert_eq!(v.document_types().len(), 11);
        let n = v.keys().len();
        assert!((120..=210).contains(&n), "{n} keys");
        // No key is fully defined in both packs: de.toml only adds aliases to core keys.
        let core: RawDoc = toml::from_str(CORE_PACK).unwrap();
        let de: RawDoc = toml::from_str(DE_PACK).unwrap();
        for (name, entry) in &de.keys {
            if core.keys.contains_key(name) {
                let t = entry.as_table().unwrap();
                assert_eq!(
                    t.keys().collect::<Vec<_>>(),
                    ["aliases"],
                    "{name} is defined in both packs"
                );
            }
        }
        // Every alias is lowercase_snake, and within one subject type no
        // alias stands for two keys (validate checks both; repeat it here).
        for k in v.keys() {
            assert!(is_lowercase_snake(&k.key), "{}", k.key);
            assert!(!k.meaning.is_empty() && k.meaning.len() <= 70, "{}", k.key);
            for a in &k.aliases {
                assert!(is_lowercase_snake(a), "{a}");
            }
        }
        for t in v.subject_types() {
            let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
            for k in v.keys_for(Some(&t.name)) {
                for a in &k.aliases {
                    if let Some(o) = seen.insert(a, &k.key) {
                        panic!("alias {a} of {} and {o} in {}", k.key, t.name);
                    }
                }
            }
            let own = v
                .keys()
                .iter()
                .filter(|k| k.types.contains(&t.name))
                .count();
            assert!(own <= 25, "{} has {own} own keys", t.name);
        }
        assert!(v.validate("packs/de.toml", DE_PACK).is_ok());
    }

    /// The alias rule (top of both packs): no single generic word as an alias
    /// of a fact key. A single word (no `_`) shorter than six letters must be
    /// an established abbreviation on the allow list; longer single words
    /// must not be on the stop list of generic words that were wrong before.
    #[test]
    fn fact_key_aliases_are_not_generic_words() {
        const ABBREVIATIONS: &[&str] = &[
            "apr", "ez", "fin", "fsa", "hu", "idnr", "kest", "kvnr", "malo", "ote", "sf", "stkl",
            "vl", "vsnr", "vwl", "zve",
        ];
        const STOP: &[&str] = &[
            "amount",
            "appointment",
            "balance",
            "benefit",
            "beitrag",
            "betriebskosten",
            "brutto",
            "commodity",
            "consumption",
            "download",
            "downstream",
            "einkommensteuer",
            "erstattung",
            "excess",
            "fahrleistung",
            "fahrzeug",
            "flaeche",
            "gehalt",
            "gesamtbetrag",
            "grundpreis",
            "gutschrift",
            "heizkosten",
            "included",
            "indemnity",
            "inspektion",
            "instalment",
            "kontonummer",
            "kreditrate",
            "maturity",
            "medium",
            "mileage",
            "mitgliedsbeitrag",
            "multiplier",
            "nebenkosten",
            "netto",
            "overdraft",
            "payment",
            "position",
            "powertrain",
            "prepayment",
            "principal",
            "probation",
            "reading",
            "reimbursed",
            "salary",
            "services",
            "stellplatz",
            "tariff",
            "termin",
            "verbrauch",
            "vorauszahlung",
            "zulassung",
        ];
        let v = std_vocab();
        for k in v.keys() {
            for a in &k.aliases {
                if a.contains('_') {
                    continue;
                }
                assert!(
                    a.chars().count() >= 6 || ABBREVIATIONS.contains(&a.as_str()),
                    "alias `{a}` of {} is a short single word; add it to the abbreviations only if it is established as a key",
                    k.key
                );
                assert!(
                    !STOP.contains(&a.as_str()),
                    "alias `{a}` of {} is a generic word",
                    k.key
                );
            }
        }
        // Every abbreviation on the list is in use, so the list cannot grow stale.
        for a in ABBREVIATIONS {
            assert!(
                v.keys().iter().any(|k| k.aliases.iter().any(|x| x == a)),
                "{a} is no longer an alias"
            );
        }
    }

    #[test]
    fn kinds_and_cadences_have_names() {
        assert_eq!(KeyKind::Money.as_str(), "money");
        assert_eq!(KeyKind::Identifier.to_string(), "identifier");
        assert_eq!(Cadence::OneOff.to_string(), "one_off");
        assert!(Cadence::Yearly.is_recurring() && !Cadence::OneOff.is_recurring());
        let v = std_vocab();
        let k = v.key("monthly_rate").unwrap();
        assert_eq!(
            (k.kind, k.cadence),
            (KeyKind::Money, Some(Cadence::Monthly))
        );
        assert!(!k.is_generic() && k.applies_to("lease") && !k.applies_to("rent"));
        assert!(v.key("start_date").unwrap().is_generic());
        assert!(v.is_subject_type("lease") && !v.is_subject_type("leasing"));
        assert!(Vocabulary::empty().keys().is_empty());
    }

    #[test]
    fn aliases_read_as_their_key() {
        let v = std_vocab();
        assert_eq!(
            v.read_key("monthly_rate", Some("lease")),
            KeyReading::Standard
        );
        for a in ["leasingrate", "monatsrate", "monthly_payment"] {
            assert_eq!(
                v.read_key(a, Some("lease")),
                KeyReading::Alias {
                    canonical: "monthly_rate".into()
                },
                "{a}"
            );
            assert_eq!(v.canonical_key(a, None), "monthly_rate");
        }
        // Words that would add a cadence, net or gross, or merge a part with
        // the whole are not aliases (the alias rule in the packs).
        for (a, t) in [
            ("rate", "lease"),
            ("finanzrate", "loan"),
            ("beitrag", "insurance"),
            ("beitrag", "membership"),
            ("gehalt", "employment"),
            ("salary", "employment"),
            ("nebenkosten", "rent"),
            ("total", "utility"),
            ("kontonummer", "bank_account"),
            ("mileage", "vehicle"),
        ] {
            assert_eq!(v.read_key(a, Some(t)), KeyReading::Unknown, "{a} in {t}");
        }
        // The financing component is its own key, not the monthly rate.
        assert_eq!(
            v.canonical_key("finanzrate", Some("lease")),
            "finance_rate_net"
        );
        // A canonical key is standard in any subject type.
        assert_eq!(v.read_key("kaltmiete", Some("lease")), KeyReading::Standard);
        assert_eq!(v.read_key("no_such_key", None), KeyReading::Unknown);
        assert_eq!(v.canonical_key("no_such_key", None), "no_such_key");
    }

    #[test]
    fn aliases_depend_on_the_subject_type() {
        let v = std_vocab();
        let alias = |c: &str| KeyReading::Alias {
            canonical: c.to_string(),
        };
        assert_eq!(
            v.read_key("monatsbeitrag", Some("insurance")),
            alias("monthly_premium")
        );
        assert_eq!(
            v.read_key("monatsbeitrag", Some("membership")),
            alias("monthly_fee")
        );
        match v.read_key("monatsbeitrag", None) {
            KeyReading::Ambiguous { candidates } => {
                assert_eq!(candidates, ["monthly_fee", "monthly_premium"]);
            }
            other => panic!("{other:?}"),
        }
        // A freeform subject type has only the generic keys.
        assert_eq!(
            v.read_key("monatsbeitrag", Some("pension")),
            KeyReading::Unknown
        );
        assert_eq!(
            v.read_key("kuendigungsfrist", Some("pension")),
            alias("notice_period")
        );
        // An alias of another type is not read, but suggested first.
        assert_eq!(
            v.read_key("leasingrate", Some("insurance")),
            KeyReading::Unknown
        );
        assert_eq!(
            v.suggest_keys("leasingrate", Some("insurance"), 3)[0],
            "monthly_rate"
        );
        assert_eq!(
            v.keys_for(Some("pension")).len(),
            v.keys().iter().filter(|k| k.is_generic()).count()
        );
        assert_eq!(v.keys_for(None).len(), v.keys().len());
    }

    #[test]
    fn types_read_with_aliases_and_freeform() {
        let v = std_vocab();
        assert_eq!(v.read_subject_type("Lease"), TypeReading::Standard);
        let r = v.read_subject_type("leasing");
        assert_eq!(
            r,
            TypeReading::Alias {
                canonical: "lease".into()
            }
        );
        assert_eq!(r.name("leasing"), "lease");
        assert_eq!(v.read_subject_type("pension"), TypeReading::Freeform);
        assert_eq!(TypeReading::Freeform.name("pension"), "pension");
        assert_eq!(
            v.read_document_type("vertrag"),
            TypeReading::Alias {
                canonical: "contract".into()
            }
        );
        assert_eq!(v.read_document_type("memo"), TypeReading::Freeform);
        assert_eq!(v.suggest_subject_types("insurence", 3), ["insurance"]);
        assert_eq!(v.suggest_document_types("invoices", 3)[0], "invoice");
    }

    #[test]
    fn suggestions_are_near_keys() {
        let v = std_vocab();
        let s = v.suggest_keys("monthly_rate_brutto", Some("lease"), 3);
        assert!(s.contains(&"monthly_rate_gross".to_string()), "{s:?}");
        let s = v.suggest_keys("kaltmite", Some("rent"), 3);
        assert_eq!(s[0], "kaltmiete");
        assert!(v.suggest_keys("zzzz", None, 3).is_empty());
        assert_eq!(similarity("", "a"), 0);
        assert_eq!(similarity("abc", "abc"), 100);
    }

    #[test]
    fn data_folder_file_adds_and_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        // No file: the standard set.
        assert_eq!(Vocabulary::load(tmp.path()).unwrap(), std_vocab());
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        std::fs::write(
            tmp.path().join("_europenny/vocab.toml"),
            "[subject_types]\npension = { meaning = \"Private pension plan\", aliases = [\"rente\"] }\n\n\
             [document_types]\nletter = { aliases = [\"memo\"] }\n\n\
             [keys]\nmonthly_rate = { aliases = [\"rate_per_month\"], meaning = \"The instalment\" }\n\
             pension_payout = { kind = \"money\", cadence = \"monthly\", types = [\"pension\"], meaning = \"Monthly pension\", aliases = [\"rente_monatlich\"] }\n\
             kaltmiete = { types = [\"rent\", \"pension\"] }\n",
        )
        .unwrap();
        let v = Vocabulary::load(tmp.path()).unwrap();
        assert_eq!(
            v.sources().last().map(String::as_str),
            Some(USER_VOCAB_FILE)
        );
        let k = v.key("monthly_rate").unwrap();
        assert_eq!(k.meaning, "The instalment");
        assert!(k.aliases.contains(&"leasingrate".to_string()));
        assert!(k.aliases.contains(&"rate_per_month".to_string()));
        assert_eq!(k.kind, KeyKind::Money);
        assert_eq!(
            v.read_subject_type("rente"),
            TypeReading::Alias {
                canonical: "pension".into()
            }
        );
        assert_eq!(
            v.read_key("rente_monatlich", Some("pension")),
            KeyReading::Alias {
                canonical: "pension_payout".into()
            }
        );
        assert!(v.key("kaltmiete").unwrap().applies_to("pension"));
        assert_eq!(
            v.read_document_type("memo"),
            TypeReading::Alias {
                canonical: "letter".into()
            }
        );
    }

    fn user_error(text: &str) -> VocabError {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        std::fs::write(tmp.path().join("_europenny/vocab.toml"), text).unwrap();
        Vocabulary::load(tmp.path()).unwrap_err()
    }

    #[test]
    fn malformed_files_name_file_and_line() {
        let e = user_error(
            "[keys]\nok_key = { kind = \"money\", meaning = \"m\" }\nbroken = { kind = \n",
        );
        assert_eq!(e.file, USER_VOCAB_FILE);
        assert_eq!(e.line, Some(3), "{e}");
        assert!(
            e.to_string()
                .starts_with("vocabulary file _europenny/vocab.toml, line 3: "),
            "{e}"
        );
        let e = user_error("[keys]\n\nx_key = { kind = \"mony\", meaning = \"m\" }\n");
        assert_eq!(e.line, Some(3), "{e}");
        assert!(e.message.contains("mony"), "{e}");
        let e = user_error("[keys]\nx_key = { kind = \"money\", meening = \"m\" }\n");
        assert_eq!(e.line, Some(2), "{e}");
        let e = user_error("[keys]\nx_key = { kind = \"money\" }\n");
        assert_eq!(
            (e.line, e.message.as_str()),
            (Some(2), "new key `x_key` needs a `meaning`")
        );
        let e = user_error("[keys]\n\nx_key = { meaning = \"m\" }\n");
        assert_eq!(e.line, Some(3));
        assert!(e.message.contains("needs a `kind`"));
        let e = user_error(
            "[keys]\nx_key = { kind = \"money\", meaning = \"m\", aliases = [\"Bad-Alias\"] }\n",
        );
        assert_eq!(e.line, Some(2));
        assert!(e.message.contains("not lowercase_snake"), "{e}");
        let e = user_error(
            "[keys]\nx_key = { kind = \"money\", meaning = \"m\", aliases = [\"leasingrate\"], types = [\"lease\"] }\n",
        );
        assert!(e.message.contains("stands for both"), "{e}");
        assert_eq!(e.line, Some(2));
        let e = user_error(
            "[keys]\nx_key = { kind = \"money\", meaning = \"m\", types = [\"pension\"] }\n",
        );
        assert!(e.message.contains("not defined"), "{e}");
        let e = user_error(
            "[keys]\nx_key = { kind = \"money\", meaning = \"m\", aliases = [\"monthly_rate\"] }\n",
        );
        assert!(e.message.contains("is itself a key"), "{e}");
        let e = user_error("[keys]\n\"Bad Key\" = { kind = \"money\", meaning = \"m\" }\n");
        assert!(e.message.contains("not lowercase_snake"), "{e}");
        let e = user_error("[subject_types]\nnew_type = { aliases = [\"x\"] }\n");
        assert!(e.message.contains("needs a `meaning`"), "{e}");
        let e = user_error(
            "[subject_types]\nnew_type = { meaning = \"m\", aliases = [\"leasing\"] }\n",
        );
        assert!(e.message.contains("claimed by"), "{e}");
        let e =
            user_error("[subject_types]\nnew_type = { meaning = \"m\", aliases = [\"lease\"] }\n");
        assert!(e.message.contains("itself a type name"), "{e}");
        let e = user_error("[keys.x_key]\nkind = \"money\"\nmeaning = \"two\\nlines\"\n");
        assert_eq!(e.line, Some(1), "{e}");
        assert!(e.message.contains("one line"), "{e}");
        let e = user_error("[stuff]\n");
        assert_eq!(e.line, Some(1), "{e}");
        // A key alias equal to a subject or document type name.
        let e = user_error(
            "[keys]\n\nx_key = { kind = \"money\", meaning = \"m\", aliases = [\"invoice\"] }\n",
        );
        assert_eq!(e.file, USER_VOCAB_FILE);
        assert_eq!(e.line, Some(3), "{e}");
        assert!(
            e.message.contains("name of a subject or document type"),
            "{e}"
        );
        let e = user_error("[keys]\nmonthly_rate = { aliases = [\"lease\"] }\n");
        assert_eq!(e.line, Some(2), "{e}");
        // A scope that is neither subject nor document.
        let e = user_error("[keys]\nmonthly_rate = { scope = \"sheet\" }\n");
        assert_eq!(e.line, Some(2), "{e}");
    }

    #[test]
    fn vocab_file_that_is_a_folder_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("_europenny/vocab.toml")).unwrap();
        let e = Vocabulary::load(tmp.path()).unwrap_err();
        assert_eq!(e.file, USER_VOCAB_FILE);
        assert!(e.message.contains("is not a file"), "{e}");
        // The check reports it as an error finding and keeps the standard set.
        let r = crate::FactBase::load(tmp.path(), &crate::Config::default())
            .unwrap()
            .check();
        let f = r
            .findings
            .iter()
            .find(|f| f.path.as_deref() == Some(USER_VOCAB_FILE))
            .unwrap();
        assert_eq!(f.severity, crate::Severity::Error);
        assert!(f.message.contains("is not a file"), "{}", f.message);
    }

    #[test]
    fn scopes_come_from_the_packs_and_can_be_overridden() {
        let v = std_vocab();
        for k in [
            "invoice_total",
            "meter_reading",
            "lohnsteuer",
            "kirchensteuer",
            "payslip_gross",
            "odometer",
        ] {
            assert_eq!(v.key(k).unwrap().scope, Scope::Document, "{k}");
        }
        for k in [
            "monthly_rate",
            "end_date",
            "notice_period",
            "kaltmiete",
            "net_loan_amount",
        ] {
            assert_eq!(v.key(k).unwrap().scope, Scope::Subject, "{k}");
        }
        assert_eq!(v.key("lohnsteuer").unwrap().cadence, None);
        assert_eq!(v.key("kirchensteuer").unwrap().cadence, None);
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        std::fs::write(
            tmp.path().join("_europenny/vocab.toml"),
            "[keys]\nmonthly_advance = { scope = \"document\" }\ninvoice_total = { scope = \"subject\" }\n",
        )
        .unwrap();
        let v = Vocabulary::load(tmp.path()).unwrap();
        assert_eq!(v.key("monthly_advance").unwrap().scope, Scope::Document);
        assert_eq!(v.key("invoice_total").unwrap().scope, Scope::Subject);
    }

    #[test]
    fn helpers() {
        assert!(is_lowercase_snake("monthly_rate") && is_lowercase_snake("co2"));
        for bad in ["", "Rate", "_x", "x_", "a__b", "a-b", "2x", "ü"] {
            assert!(!is_lowercase_snake(bad), "{bad}");
        }
        assert_eq!(line_at("a\nb\nc", 2), 2);
        assert_eq!(line_at("a", 99), 1);
        assert_eq!(line_of("[keys]\na = 1\n[keys.b]\n", "keys", "b"), Some(3));
        assert_eq!(line_of("[keys]\na = 1\n", "keys", "a"), Some(2));
        assert_eq!(line_of("[other]\na = 1\n", "keys", "a"), None);
    }
}
