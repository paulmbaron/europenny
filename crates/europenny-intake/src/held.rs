//! Whether a document a person handed over in a chat is described or filed,
//! so that one that is not can be named. Decided in this order: it has an
//! entry of its own; it is the source or an original of a sheet; its content
//! is that of an entry or an original. A folder entry describes no file by
//! itself.
//!
//! Its own entry stands for a file also when the file changed since: that it
//! is stale is said elsewhere. Only an entry that says `skip` holds no longer
//! than the content it was written for.
//!
//! Reads only, and little: a file is hashed only when one of the same size
//! is known, and at most [`HELD_BYTES`] in one go.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use europenny_facts::{
    Entry, FactBase, IndexBase, entry_location, is_outside, parse_entry, sha256_file,
};
use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::IntakeError;
use crate::index_scope::{IndexScope, abs_of, stamp_time};
use crate::outside::{Place, TakenFor, drive_of, drive_there, locate_for};
use crate::safety::{shown, spelled_below};

/// The most bytes one [`HeldCheck`] hashes.
pub const HELD_BYTES: u64 = 64 * 1024 * 1024;

/// How a document the person handed over stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// Not compared yet: a disk or a part of the record did not answer.
    New,
    /// Not compared: its drive is not there.
    NoDrive,
    /// Not compared: beyond [`HELD_BYTES`].
    TooLarge,
    /// Not described or filed.
    Open,
    /// Nothing to name: described or filed, said not to be worth keeping,
    /// gone, empty, or where no entry may describe a file.
    Done,
}

impl Standing {
    /// Why it is not known whether the document is described.
    pub fn not_compared(self) -> Option<&'static str> {
        match self {
            Standing::New => Some("not compared yet"),
            Standing::NoDrive => Some("not compared, its drive is not there"),
            Standing::TooLarge => Some("not compared, too large"),
            Standing::Open | Standing::Done => None,
        }
    }
}

/// What is compared with, read once for many documents.
pub struct HeldCheck<'a> {
    cfg: &'a IntakeConfig,
    data: PathBuf,
    scope: IndexScope,
    /// The files of the sheets, their paths in lower case.
    filed: HashSet<String>,
    sizes: HashMap<u64, Vec<String>>,
    left: u64,
}

impl<'a> HeldCheck<'a> {
    /// By the entry of its own path alone, without the record.
    pub fn new(cfg: &'a IntakeConfig) -> Result<Self, IntakeError> {
        let root = cfg.require_data()?;
        Ok(HeldCheck {
            cfg,
            data: std::fs::canonicalize(root).map_err(crate::error::io_err(root))?,
            scope: IndexScope::load(cfg)?,
            filed: HashSet::new(),
            sizes: HashMap::new(),
            left: HELD_BYTES,
        })
    }

    /// Also by what is filed, and by the content.
    pub fn with_record(mut self, base: &FactBase, index: &IndexBase) -> Self {
        for e in index.entries().iter().filter(|e| !e.is_folder()) {
            self.know(e);
        }
        for s in base.sheets() {
            let files = s.originals.iter().map(|o| &o.file).chain(&s.source);
            self.filed.extend(files.map(|p| p.to_lowercase()));
            for o in &s.originals {
                if let Ok(m) = std::fs::symlink_metadata(abs_of(&self.data, &o.file)) {
                    let same = self.sizes.entry(m.len()).or_default();
                    same.push(o.sha256.clone());
                }
            }
        }
        self
    }

    /// Remember the content `e` was written for.
    fn know(&mut self, e: &Entry) {
        if let (Some(size), Some(sha)) = (e.size, &e.sha256) {
            self.sizes.entry(size).or_default().push(sha.clone());
        }
    }

    #[cfg(test)]
    pub(crate) fn set_left(&mut self, bytes: u64) {
        self.left = bytes;
    }

    /// How the document at the absolute `path` (forward slashes) stands.
    pub fn of(&mut self, path: &str) -> Standing {
        if !drive_there(drive_of(path).0) {
            return Standing::NoDrive;
        }
        let Ok(Place::Outside(file)) = locate_for(self.cfg, path, TakenFor::Entry) else {
            return Standing::Done;
        };
        let name = match spelled_below(&self.data, &file) {
            Some(p) => p.strip_prefix(&self.data).map(shown).unwrap_or_default(),
            None => shown(&file),
        };
        let meta = match std::fs::symlink_metadata(&file) {
            Ok(m) if m.len() > 0 => m,
            _ => return Standing::Done,
        };
        if let Some(e) = self.entry(&name) {
            let same_time = meta.modified().ok().map(stamp_time) == e.modified;
            if e.skip.is_none() || (e.size == Some(meta.len()) && same_time) {
                return Standing::Done;
            }
            self.know(&e);
        }
        if !is_outside(&name) && self.scope.refusal(&name).is_some()
            || self.filed.contains(&name.to_lowercase())
        {
            return Standing::Done;
        }
        let size = meta.len();
        let Some(known) = self.sizes.get(&size) else {
            return Standing::Open;
        };
        if size > self.left {
            return Standing::TooLarge;
        }
        self.left -= size;
        match sha256_file(&file) {
            Ok(sha) if known.contains(&sha) => Standing::Done,
            Ok(_) => Standing::Open,
            Err(_) => Standing::New,
        }
    }

    /// The entry of the file `name`, whose place follows from the path.
    fn entry(&self, name: &str) -> Option<Entry> {
        let at = entry_location(name)?;
        let text = std::fs::read_to_string(abs_of(&self.data, &at)).ok()?;
        let e = parse_entry(&text, Some(&at), &self.cfg.facts).entry?;
        (e.path.to_lowercase() == name.to_lowercase()).then_some(e)
    }
}
