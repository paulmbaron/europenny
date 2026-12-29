//! Settings, the per-call context, loading of facts and bank data, and the
//! cache that keeps bank data between calls.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::SystemTime;

use chrono::NaiveDate;
use europenny_bank::{
    Answer, Assessment, BankError, Coverage, DataHorizon, Date, Detection, Finding, FindingsConfig,
    ImportRecord, SCHEMA_VERSION, Store, Transaction, assess, detect_series,
};
use europenny_facts::{Config, FactBase, IndexBase, index_fingerprint};
use europenny_intake::IndexTodo;

/// Where the data lives and how sheets are read. Fixed for the server's lifetime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The data folder (vaults with their sheets folders).
    pub data_dir: PathBuf,
    /// The bank store; it may be missing.
    pub db_path: PathBuf,
    /// True in a reading run, whatever the profile: decided here for the
    /// server and the command line.
    pub reading_run: bool,
    /// Why the folder names cannot be known (a damaged settings file):
    /// every tool answers with it.
    pub folders_problem: Option<String>,
    /// Why the set-up at the server's start failed, if it did: every tool
    /// says so as long as the folder has no names.
    pub set_up_problem: Option<String>,
    /// Name of the sheets folder inside each vault.
    pub sheets_dir: String,
    /// Names accepted as the `user` level.
    pub user_aliases: Vec<String>,
    /// Name of the inbox folder inside the data folder.
    pub inbox_dir: String,
    /// Which tools the server offers ([`crate::tools::PROFILE_TABLE`]).
    pub profile: ToolProfile,
    /// Most sheets `sheet_write` files in one server run under the
    /// unattended profile.
    pub run_limit: usize,
    /// Largest original a write files, in MB.
    pub max_original_mb: u64,
    /// True when this server run made the data folder: the overview says
    /// so, so that a mistyped path is noticed.
    pub created_now: bool,
    /// The clients' own folders, for `setup`: only the program knows them.
    pub outside: europenny_sessions::Outside,
}

/// Sheets one unattended server run files at most, unless configured.
pub const DEFAULT_RUN_LIMIT: usize = 20;

/// Index entries one unattended server run writes at most.
pub const INDEX_RUN_LIMIT: usize = 400;

/// Which tools a server offers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolProfile {
    /// Every tool.
    #[default]
    Full,
    /// The tools that only read; the digest without `mark_read`.
    ReadOnly,
    /// What an unattended intake run needs: reading, checking, writing
    /// sheets (up to the run limit), pulling and noting, noting sessions and
    /// setting up projects; never reviewing, acknowledging, recovering,
    /// confirming a decision, closing a project or marking the digest read.
    Unattended,
}

impl ToolProfile {
    /// The name on the command line: `full`, `read-only`, `unattended`.
    pub fn as_str(self) -> &'static str {
        match self {
            ToolProfile::Full => "full",
            ToolProfile::ReadOnly => "read-only",
            ToolProfile::Unattended => "unattended",
        }
    }

    /// The profile of a command line name.
    pub fn parse(s: &str) -> Option<Self> {
        [
            ToolProfile::Full,
            ToolProfile::ReadOnly,
            ToolProfile::Unattended,
        ]
        .into_iter()
        .find(|p| p.as_str() == s.trim())
    }
}

/// The loaded index, kept between tool calls while the index folder is
/// unchanged (the same names, sizes and modification times below it), so a
/// call does not read every entry again.
#[derive(Debug, Default)]
pub struct IndexCache {
    slot: Mutex<Option<(String, Arc<IndexBase>)>>,
}

impl IndexCache {
    /// The index of `data_dir`, from the cache when its folder has not changed.
    pub fn get_or_load(&self, data_dir: &Path, cfg: &Config) -> Result<Arc<IndexBase>, String> {
        let key = index_fingerprint(data_dir);
        let mut slot = lock(&self.slot);
        if let Some((k, index)) = slot.as_ref()
            && *k == key
        {
            return Ok(Arc::clone(index));
        }
        let index = Arc::new(
            IndexBase::load(data_dir, cfg).map_err(|e| format!("cannot read the index: {e}"))?,
        );
        *slot = (!unread(index.issues())).then(|| (key, Arc::clone(&index)));
        Ok(index)
    }
}

/// Whether a file could not be read, as when another program holds it: such a
/// load answers this call and is not kept. The files' sizes and times say
/// nothing about it.
fn unread(issues: &[europenny_facts::Finding]) -> bool {
    issues.iter().any(|i| i.message.contains("cannot read"))
}

/// The loaded sheets with what a search asks of them, worked out once.
#[derive(Debug)]
pub struct Facts {
    base: FactBase,
    states: OnceLock<crate::search::FactStates>,
    texts: OnceLock<Vec<String>>,
}

/// The sheets as read, and with the deadlines closed that were settled when
/// last asked.
#[derive(Debug)]
struct KeptFacts {
    /// [`facts_fingerprint`].
    key: String,
    read: Arc<Facts>,
    settled: Option<(Settled, Arc<IndexBase>, Arc<Facts>)>,
}

type Settled = Vec<(europenny_facts::DeadlineRef, String)>;

impl Facts {
    pub(crate) fn of(base: FactBase) -> Arc<Facts> {
        Arc::new(Facts {
            base,
            states: OnceLock::new(),
            texts: OnceLock::new(),
        })
    }

    /// Everything searched of each sheet, folded.
    pub(crate) fn texts(&self) -> &[String] {
        self.texts.get_or_init(|| {
            let text = |s| crate::search::sheet_text(s, self.states());
            self.base.sheets().iter().map(text).collect()
        })
    }

    /// Which values are current, and why the others are not.
    pub(crate) fn states(&self) -> &crate::search::FactStates {
        self.states
            .get_or_init(|| crate::search::fact_states(&self.base))
    }
}

impl std::ops::Deref for Facts {
    type Target = FactBase;

    fn deref(&self) -> &FactBase {
        &self.base
    }
}

/// What the loaded sheets depend on: the settings, the vocabulary, and every
/// name below a sheets folder with its size and time. Reads metadata only.
fn facts_fingerprint(data: &Path, cfg: &Config) -> String {
    fn stamp(p: &Path, out: &mut String) -> bool {
        // As the loader sees it: through a link.
        let m = std::fs::metadata(p).ok();
        let time = m.as_ref().and_then(|m| m.modified().ok());
        let len = m.as_ref().map(std::fs::Metadata::len);
        out.push_str(&format!("{}\t{len:?}\t{time:?}\n", p.display()));
        m.is_some_and(|m| m.is_dir())
    }
    fn names(dir: &Path) -> Vec<PathBuf> {
        let read = std::fs::read_dir(dir).into_iter().flatten();
        let mut v: Vec<PathBuf> = read.filter_map(|e| Some(e.ok()?.path())).collect();
        v.sort();
        v
    }
    fn walk(dir: &Path, depth: usize, out: &mut String) {
        for p in names(dir) {
            if stamp(&p, out) && depth < 16 {
                walk(&p, depth + 1, out);
            }
        }
    }
    let mut out = format!("{cfg:?}\n");
    stamp(
        &data.join(europenny_facts::vocab::USER_VOCAB_FILE),
        &mut out,
    );
    for vault in names(data) {
        let sheets = vault.join(cfg.sheets_dir());
        if stamp(&sheets, &mut out) {
            walk(&sheets, 0, &mut out);
        }
    }
    out
}

/// What lasts for one server run: the sheets written in it, against the
/// unattended profile's run limit, and the index entries written, against
/// [`INDEX_RUN_LIMIT`].
#[derive(Debug, Default)]
pub struct ServerRun {
    sheet_writes: AtomicUsize,
    index_writes: AtomicUsize,
    index: IndexCache,
    facts: Mutex<Option<KeptFacts>>,
    /// The report-only coverage, keyed on `coverage_fingerprint`.
    coverage: Mutex<Option<(String, Arc<IndexTodo>)>>,
    /// Looks for words typed just now in clients without hooks.
    pub(crate) fresh: crate::fresh::Fresh,
    /// Archive files read for search, kept for the run.
    chats: Mutex<europenny_sessions::ChatCache>,
    /// What was decided on the context stored with decisions.
    views: Mutex<europenny_sessions::ViewCache>,
}

/// Move `counter` to `f` of its value in one atomic step; false, and the
/// counter unchanged, when `f` gives `None`. (`try_update` does this from
/// Rust 1.95; the workspace builds from 1.89.)
fn step(counter: &AtomicUsize, f: impl Fn(usize) -> Option<usize>) -> bool {
    let mut now = counter.load(Ordering::SeqCst);
    loop {
        let Some(next) = f(now) else {
            return false;
        };
        match counter.compare_exchange_weak(now, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(seen) => now = seen,
        }
    }
}

impl ServerRun {
    /// A run with nothing written yet.
    pub fn new() -> Self {
        ServerRun::default()
    }

    /// The person's archived typed messages, through the run's cache: a
    /// file is read again only when its size or time changed, and at most
    /// [`europenny_sessions::CHAT_READ_BOUND`] bytes are read afresh.
    pub fn archived_chats(
        &self,
        data: &std::path::Path,
    ) -> Result<europenny_sessions::ChatArchive, europenny_sessions::SessionError> {
        let mut cache = match self.chats.lock() {
            Ok(c) => c,
            Err(p) => p.into_inner(),
        };
        europenny_sessions::archived_chats_cached(
            data,
            &mut cache,
            europenny_sessions::CHAT_READ_BOUND,
        )
    }

    /// Every chat's turns with the files and folders they touched, through
    /// the same cache and bound, and beyond the archive what running chats
    /// wrote since ([`europenny_sessions::chat_work`]).
    pub fn chat_work(
        &self,
        data: &std::path::Path,
    ) -> Result<europenny_sessions::ChatWork, europenny_sessions::SessionError> {
        europenny_sessions::chat_work(
            data,
            &mut lock(&self.chats),
            europenny_sessions::CHAT_READ_BOUND,
        )
    }

    /// Run `f` with what the run keeps about stored context, so a chat is
    /// read again for it only when its files changed.
    pub(crate) fn with_views<T>(
        &self,
        f: impl FnOnce(&mut europenny_sessions::ViewCache) -> T,
    ) -> T {
        f(&mut lock(&self.views))
    }

    /// Reserve one sheet write under `limit`: false when the run has used
    /// it up. Give it back with [`ServerRun::release`] when the write fails.
    pub fn reserve(&self, limit: usize) -> bool {
        step(&self.sheet_writes, |n| (n < limit).then_some(n + 1))
    }

    /// Give back a reservation whose write did not happen.
    pub fn release(&self) {
        step(&self.sheet_writes, |n| n.checked_sub(1));
    }

    /// Sheets written in this run so far.
    pub fn written(&self) -> usize {
        self.sheet_writes.load(Ordering::SeqCst)
    }

    /// Reserve one index entry write under `limit`, as [`ServerRun::reserve`]
    /// does for sheets; give it back with [`ServerRun::release_index`].
    pub fn reserve_index(&self, limit: usize) -> bool {
        step(&self.index_writes, |n| (n < limit).then_some(n + 1))
    }

    /// Give back an index reservation whose write did not happen.
    pub fn release_index(&self) {
        step(&self.index_writes, |n| n.checked_sub(1));
    }

    /// The cache of the loaded index.
    pub fn index_cache(&self) -> &IndexCache {
        &self.index
    }

    /// The coverage for `key` from this run's cache, else `load`ed and kept.
    pub(crate) fn coverage(
        &self,
        key: &str,
        load: impl FnOnce() -> Result<IndexTodo, String>,
    ) -> Result<Arc<IndexTodo>, String> {
        let mut slot = lock(&self.coverage);
        if let Some((k, todo)) = slot.as_ref()
            && k == key
        {
            return Ok(Arc::clone(todo));
        }
        let todo = Arc::new(load()?);
        *slot = Some((key.to_string(), Arc::clone(&todo)));
        Ok(todo)
    }

    /// Index entries written in this run so far.
    pub fn index_written(&self) -> usize {
        self.index_writes.load(Ordering::SeqCst)
    }
}

impl Settings {
    /// Defaults: the store at `<data>/_europenny/europenny.db`, the data
    /// folder's own folder names, the full profile.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        let names = europenny_intake::Folders::default();
        Settings {
            db_path: data_dir.join("_europenny").join("europenny.db"),
            data_dir,
            folders_problem: None,
            set_up_problem: None,
            sheets_dir: names.sheets,
            user_aliases: Vec::new(),
            inbox_dir: names.inbox,
            profile: ToolProfile::Full,
            run_limit: DEFAULT_RUN_LIMIT,
            max_original_mb: europenny_intake::DEFAULT_MAX_ORIGINAL_MB,
            created_now: false,
            outside: europenny_sessions::Outside::default(),
            reading_run: europenny_sessions::in_reading_run(),
        }
        .with_folders(None, None)
    }

    /// The folder names decided again with those given on the command line
    /// ([`europenny_intake::Folders::of`]).
    pub fn with_folders(mut self, inbox: Option<&str>, sheets: Option<&str>) -> Self {
        match europenny_intake::Folders::of(&self.data_dir, inbox, sheets) {
            Ok(f) => {
                self.folders_problem = None;
                self.inbox_dir = f.inbox;
                self.sheets_dir = f.sheets;
            }
            Err(e) => self.folders_problem = Some(e.to_string()),
        }
        self
    }

    /// Why no tool can answer from this data folder, if so.
    pub(crate) fn unusable(&self) -> Option<String> {
        if !self.data_dir.is_dir() {
            Some(no_data_message(&self.data_dir))
        } else if self.folders_problem.is_some() {
            self.folders_problem.clone()
        } else if let Some(why) = &self.set_up_problem
            && europenny_intake::Folders::known(&self.data_dir).is_err()
        {
            Some(format!(
                "the data folder {} could not be set up, so nothing is read or written: {why}",
                europenny_intake::shown(&self.data_dir)
            ))
        } else if self.profile == ToolProfile::Unattended
            && europenny_intake::Folders::known(&self.data_dir).is_err()
        {
            // Only a start with the person gives a folder its names: until
            // then nothing here is known to be europenny's.
            Some(format!(
                "the data folder {} was never set up: nothing in it is known to be europenny's, so a run without the person reads and changes nothing; it is set up when a chat with the person starts on it",
                europenny_intake::shown(&self.data_dir)
            ))
        } else {
            None
        }
    }

    /// The intake crate's settings.
    pub fn intake(&self) -> europenny_intake::IntakeConfig {
        let c = europenny_intake::IntakeConfig::new(&self.data_dir)
            .with_inbox_dir(&self.inbox_dir)
            .with_facts(self.config())
            .with_max_original_mb(self.max_original_mb)
            // Without the person, documents come from the inbox only and an
            // index entry is not replaced whole.
            .with_person_present(self.profile == ToolProfile::Full && !self.reading_run);
        // Tests put their drop folders in temporary folders, which lie in
        // AppData; a build for use always applies every system folder.
        #[cfg(test)]
        let c = c.with_system_dirs(europenny_intake::SystemDirs::none());
        c
    }

    /// The facts crate's parse settings.
    pub fn config(&self) -> Config {
        self.user_aliases
            .iter()
            .fold(
                Config::default().with_sheets_dir(&self.sheets_dir),
                |c, a| c.with_user_alias(a),
            )
            .with_aliases_of(&self.data_dir)
            // What lies outside the data folder is for a chat with the
            // person only.
            .with_outside(self.profile != ToolProfile::Unattended && !self.reading_run)
    }
}

/// What one tool call works with: settings, the date it treats as today, the
/// timestamp it records for answers and the bank cache shared by
/// all calls.
#[derive(Debug, Clone)]
pub struct Ctx<'a> {
    /// Where the data lives.
    pub settings: &'a Settings,
    /// The default `as_of` date: the person's local date.
    pub today: NaiveDate,
    /// Timestamp recorded with an answer, for example `2026-12-04T08:00:00Z`.
    pub now: String,
    /// Bank data kept between calls.
    pub cache: &'a BankCache,
    /// What lasts for the server run: the sheets written in it.
    pub run: &'a ServerRun,
}

/// What identifies the state of the store file: path, size, modification
/// time, and the number of bookings and imports in it. A change of any of
/// them means the cached data is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoreKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    bookings: usize,
    imports: usize,
}

/// Most `as_of` dates whose findings are kept at once.
const MAX_CACHED_DATES: usize = 16;

/// A cache key: the date asked about and a fingerprint of the answers the
/// result was computed with.
type Key = (Date, u64);

/// The bookings of the store with their series and the assessment of their
/// expected payments, computed when first asked for and then kept until the
/// store changes.
#[derive(Debug, Default)]
pub(crate) struct BankData {
    pub txns: Vec<Transaction>,
    /// The store's coverage (stretches, proof, closed accounts); `None`
    /// without a store: complete exports are assumed.
    pub coverage: Option<Coverage>,
    detection: OnceLock<Detection>,
    /// The one assessment per `as_of` and answers: findings, data horizon,
    /// the series' expected payments. Every surface reads it.
    assessments: Mutex<HashMap<Key, Arc<Assessment>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic in another call must not stop this one; the data stays valid.
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The key for `as_of` and `answers`.
fn key(as_of: Date, answers: &[Answer]) -> Key {
    let mut h = DefaultHasher::new();
    answers.hash(&mut h);
    (as_of, h.finish())
}

/// The value cached under `key`, or `make()` stored under it; the map is
/// emptied when it holds [`MAX_CACHED_DATES`] entries.
fn cached<T>(map: &Mutex<HashMap<Key, Arc<T>>>, key: Key, make: impl FnOnce() -> T) -> Arc<T> {
    if let Some(found) = lock(map).get(&key) {
        return Arc::clone(found);
    }
    let value = Arc::new(make());
    let mut map = lock(map);
    if map.len() >= MAX_CACHED_DATES {
        map.clear();
    }
    map.insert(key, Arc::clone(&value));
    value
}

impl BankData {
    pub fn new(txns: Vec<Transaction>) -> Self {
        BankData {
            txns,
            ..BankData::default()
        }
    }

    /// With the store's coverage.
    pub fn with_coverage(mut self, coverage: Coverage) -> Self {
        self.coverage = Some(coverage);
        self
    }

    /// The recurring series of all bookings, detected once.
    pub fn detection(&self) -> &Detection {
        self.detection.get_or_init(|| detect_series(&self.txns))
    }

    /// Latest booking date.
    pub fn latest_booking(&self) -> Option<Date> {
        self.txns.iter().map(|t| t.booking_date).max()
    }

    /// The assessment as of a date with `answers` applied: every expected
    /// payment judged once, the findings (historic included) and the data
    /// horizon. Uses the series of [`BankData::detection`] when no booking
    /// lies after `as_of`.
    pub fn assessment(&self, as_of: Date, answers: &[Answer]) -> Arc<Assessment> {
        cached(&self.assessments, key(as_of, answers), || {
            assess(
                &self.txns,
                self.detection(),
                as_of,
                &FindingsConfig::default(),
                self.coverage.as_ref(),
                answers,
            )
        })
    }

    /// The findings of [`BankData::assessment`].
    #[cfg(test)]
    pub fn findings(&self, as_of: Date, answers: &[Answer]) -> Vec<Finding> {
        self.assessment(as_of, answers).findings.clone()
    }

    /// The data horizon of [`BankData::assessment`].
    #[cfg(test)]
    pub fn horizon(&self, as_of: Date, answers: &[Answer]) -> DataHorizon {
        self.assessment(as_of, answers).horizon.clone()
    }

    /// Whether the assessment for `as_of` is already computed.
    #[cfg(test)]
    pub fn has_findings(&self, as_of: Date) -> bool {
        lock(&self.assessments).keys().any(|k| k.0 == as_of)
    }
}

/// Bank data kept between tool calls, for one store file. Each call still
/// opens the store (for answers and imports); the bookings, their
/// series and findings are reused while the file is unchanged.
#[derive(Debug, Default)]
pub struct BankCache {
    slot: Mutex<Option<(StoreKey, Arc<BankData>)>>,
}

impl BankCache {
    /// An empty cache.
    pub fn new() -> Self {
        BankCache::default()
    }

    /// Forget the cached data, for example after writing to the store.
    pub fn invalidate(&self) {
        *lock(&self.slot) = None;
    }

    fn get_or_load(
        &self,
        key: StoreKey,
        load: impl FnOnce() -> Result<BankData, String>,
    ) -> Result<Arc<BankData>, String> {
        let mut slot = lock(&self.slot);
        if let Some((k, data)) = slot.as_ref()
            && *k == key
        {
            return Ok(Arc::clone(data));
        }
        let data = Arc::new(load()?);
        *slot = Some((key, Arc::clone(&data)));
        Ok(data)
    }

    /// Whether data for the store is cached (for tests).
    #[cfg(test)]
    pub(crate) fn is_warm(&self) -> bool {
        lock(&self.slot).is_some()
    }
}

/// The bank store, open for one call, with the cached data.
pub(crate) struct Bank {
    pub store: Store,
    pub data: Arc<BankData>,
    /// For an older store: what is not shown until a writing command
    /// upgrades it.
    pub upgrade_note: Option<String>,
}

impl Bank {
    pub fn txns(&self) -> &[Transaction] {
        &self.data.txns
    }

    /// Latest booking date in the store.
    pub fn latest_booking(&self) -> Option<Date> {
        self.data.latest_booking()
    }

    /// The most recent import, if the store recorded one.
    pub fn last_import(&self) -> Result<Option<ImportRecord>, String> {
        let imports = self
            .store
            .imports()
            .map_err(|e| format!("bank store: {e}"))?;
        Ok(imports
            .into_iter()
            .max_by(|a, b| a.imported_at.cmp(&b.imported_at)))
    }

    /// The person's answers in the store, read on every call.
    pub(crate) fn answers(&self) -> Result<Vec<Answer>, String> {
        self.store.answers().map_err(|e| format!("bank store: {e}"))
    }

    /// The assessment as of a date with the store's answers. The
    /// migration notice is left out once a writing command recorded it as
    /// shown.
    pub fn assessment(&self, as_of: Date) -> Result<Arc<Assessment>, String> {
        let a = self.data.assessment(as_of, &self.answers()?);
        if a.notice.is_some()
            && self
                .store
                .migration_notice_shown()
                .map_err(|e| format!("bank store: {e}"))?
        {
            let mut quiet = (*a).clone();
            quiet.notice = None;
            return Ok(Arc::new(quiet));
        }
        Ok(a)
    }

    /// All findings as of a date (historic and answered included).
    pub fn findings(&self, as_of: Date) -> Result<Vec<Finding>, String> {
        Ok(self.assessment(as_of)?.findings.clone())
    }

    /// Where the bank data ends as of a date and what it cannot check.
    pub fn horizon(&self, as_of: Date) -> Result<DataHorizon, String> {
        Ok(self.assessment(as_of)?.horizon.clone())
    }
}

/// The bank side: absent (nothing imported yet) or open.
pub(crate) enum BankState {
    Missing(PathBuf),
    Open(Bank),
}

/// The sentence for a missing store.
pub(crate) const NO_BANK: &str = "no bank data has been imported yet, so nothing is known about payments; the person can give this chat a CSV export from their bank (statement_guide)";

/// The oldest schema a reading tool answers from: version 2 has the
/// acknowledgements; it is read without statement periods.
pub(crate) const MIN_READ_VERSION: i64 = 2;

/// The sentence for a store of an older schema: reading never migrates.
pub(crate) fn older_schema_message(path: &Path, version: i64) -> String {
    format!(
        "the bank store {} has the older schema {version} (this build: {SCHEMA_VERSION}); reading leaves it as it is: run `europenny bank import` (or answer a finding) to upgrade it",
        display(path)
    )
}

/// The sentence for a missing data folder.
pub(crate) fn no_data_message(path: &Path) -> String {
    format!("data folder not found: {}", display(path))
}

/// A path with forward slashes, for messages.
pub(crate) fn display(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

impl Ctx<'_> {
    /// Load the fact sheets. A missing folder is an error message, not a panic.
    /// The index entries of the data folder, read again only when the index
    /// folder changed since the last call of this server run.
    pub fn index(&self) -> Result<Arc<IndexBase>, String> {
        self.run
            .index_cache()
            .get_or_load(&self.settings.data_dir, &self.settings.config())
    }

    /// The fact sheets, with every deadline read as done that the person's
    /// words settle. Records that cannot be read close nothing: the deadline
    /// stays open, and the index notes say so. The sheets are read again only
    /// when one changed; what is settled is asked at each call.
    pub fn facts(&self) -> Result<Arc<Facts>, String> {
        let (data, cfg) = (&self.settings.data_dir, self.settings.config());
        let key = facts_fingerprint(data, &cfg);
        let mut slot = lock(&self.run.facts);
        let kept = slot
            .take()
            .filter(|k| k.key == key && !unread(k.read.load_issues()));
        let kept = match kept {
            Some(k) => k,
            None => KeptFacts {
                key,
                read: Facts::of(
                    FactBase::load(data, &cfg)
                        .map_err(|e| format!("cannot read the fact sheets: {e}"))?,
                ),
                settled: None,
            },
        };
        let kept = slot.insert(kept);
        let said = europenny_sessions::settled_deadlines(data).unwrap_or_default();
        if said.is_empty() {
            return Ok(Arc::clone(&kept.read));
        }
        let index = self.index().unwrap_or_default();
        if let Some((s, i, facts)) = &kept.settled
            && *s == said
            && Arc::ptr_eq(i, &index)
        {
            return Ok(Arc::clone(facts));
        }
        let base = kept
            .read
            .base
            .clone()
            .with_settled(Arc::clone(&index), &said);
        let facts = Facts::of(base);
        kept.settled = Some((said, index, Arc::clone(&facts)));
        Ok(facts)
    }

    /// Open the bank store for reading, with its bookings from the cache
    /// when the store has not changed. It is opened read-only in every
    /// profile: nothing is created, initialised or migrated, so reading never
    /// changes it. A missing or empty store holds no bank data; a file
    /// without the store's schema is not a store; an older schema is named
    /// with the command that brings it up to date; a newer one is an error.
    pub(crate) fn bank(&self) -> Result<BankState, String> {
        self.open_bank_store(false).map(|(b, _)| b)
    }

    /// The bank store opened for writing, for the one tool that writes to
    /// it, `finding_state`, which holds the data folder's write lock: an older
    /// schema is copied beside it and migrated, and the run log line of that
    /// upgrade comes back. Never creates the store.
    pub(crate) fn bank_for_writing(
        &self,
    ) -> Result<(BankState, Option<europenny_intake::JournalEntry>), String> {
        self.open_bank_store(true)
    }

    fn open_bank_store(
        &self,
        write: bool,
    ) -> Result<(BankState, Option<europenny_intake::JournalEntry>), String> {
        let path = &self.settings.db_path;
        if !path.exists() {
            return Ok((BankState::Missing(path.clone()), None));
        }
        if !path.is_file() {
            return Err(format!("bank store {} is not a file", display(path)));
        }
        let unreadable = |e: &dyn std::fmt::Display| {
            format!("cannot read the bank store {}: {e}", display(path))
        };
        let cannot_open = |e: &BankError| match e {
            BankError::NotAStore(_) => e.to_string().replace('\\', "/"),
            _ => format!("cannot open the bank store {}: {e}", display(path)),
        };
        let Some(read) = Store::open_read_only(path).map_err(|e| cannot_open(&e))? else {
            return Ok((BankState::Missing(path.clone()), None));
        };
        let version = read.schema_version().map_err(|e| unreadable(&e))?;
        let mut migrated = None;
        let store = if write {
            // The same checks as every bank write: a file directly in
            // `<data>/_europenny/`; `Store::open` refuses a link or a
            // second name.
            if let Some(p) = crate::bank_tools::store_path_problem(&self.settings.data_dir, path) {
                return Err(p);
            }
            drop(read);
            let store = Store::open(path).map_err(|e| cannot_open(&e))?;
            migrated = crate::bank_tools::migration_of(&store);
            store
        } else if version < MIN_READ_VERSION {
            // Without the acknowledgements table its findings would show
            // what the person acknowledged: refused, not guessed.
            return Err(older_schema_message(path, version));
        } else {
            // Version 2 reads as it is; `upgrade_note` names what it lacks.
            read
        };
        let meta = std::fs::metadata(path).map_err(|e| unreadable(&e))?;
        let key = StoreKey {
            path: path.clone(),
            len: meta.len(),
            modified: meta.modified().ok(),
            bookings: store.count().map_err(|e| unreadable(&e))?,
            imports: store.imports().map_err(|e| unreadable(&e))?.len(),
        };
        let data = self.cache.get_or_load(key, || {
            let txns = store.transactions(None, None).map_err(|e| unreadable(&e))?;
            let coverage = store.coverage_view().map_err(|e| unreadable(&e))?;
            Ok(BankData::new(txns).with_coverage(coverage))
        })?;
        let upgrade_note = store.upgrade_note();
        Ok((
            BankState::Open(Bank {
                store,
                data,
                upgrade_note,
            }),
            migrated,
        ))
    }

    /// `as_of` from an argument, else today.
    pub(crate) fn as_of(&self, arg: Option<&str>) -> Result<NaiveDate, String> {
        match arg {
            None => Ok(self.today),
            Some(s) => parse_date(s, "as_of"),
        }
    }
}

/// Parse `YYYY-MM-DD` or say which argument is wrong.
pub(crate) fn parse_date(s: &str, what: &str) -> Result<NaiveDate, String> {
    europenny_facts::parse_iso_date(s)
        .ok_or_else(|| format!("{what} must be a date YYYY-MM-DD, got {s:?}"))
}

/// The bank crate's date type for a chrono date.
pub(crate) fn bank_date(d: NaiveDate) -> Result<Date, String> {
    Date::parse_iso(&d.to_string()).map_err(|e| format!("date {d}: {e}"))
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Shared fixtures: the synthetic data folder and a store with both
    //! synthetic bank exports imported.

    use std::path::PathBuf;

    use chrono::NaiveDate;
    use europenny_bank::{Profile, Store, parse_csv};

    use super::{BankCache, Ctx, Settings};

    /// A temporary folder with no link on its path (the macOS temp folder
    /// lies under `/var`, a link, and folders under a link are refused).
    pub(crate) fn link_free_tempdir() -> tempfile::TempDir {
        if cfg!(windows) {
            return tempfile::tempdir().unwrap();
        }
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        tempfile::tempdir_in(base).unwrap()
    }

    pub fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    pub fn d(s: &str) -> NaiveDate {
        europenny_facts::parse_iso_date(s).unwrap()
    }

    /// A temporary folder with the bank fixtures imported into `europenny.db`.
    pub struct Env {
        pub settings: Settings,
        pub cache: BankCache,
        pub run: super::ServerRun,
        _tmp: tempfile::TempDir,
    }

    impl Env {
        pub fn ctx(&self) -> Ctx<'_> {
            Ctx {
                settings: &self.settings,
                today: d("2026-12-04"),
                now: "2026-12-04T08:00:00Z".to_string(),
                cache: &self.cache,
                run: &self.run,
            }
        }
    }

    pub fn import_fixtures(db: &std::path::Path) {
        let profile =
            Profile::load(&fixtures().join("bank/profiles/musterbank-west.toml")).unwrap();
        let mut store = Store::open(db).unwrap();
        for (name, at) in [
            (
                "musterbank-west-2025-10-to-2026-08.csv",
                "2026-09-01T07:00:00Z",
            ),
            (
                "musterbank-west-2026-07-to-2026-11.csv",
                "2026-12-01T07:00:00Z",
            ),
        ] {
            let bytes = std::fs::read(fixtures().join("bank").join(name)).unwrap();
            let rows = parse_csv(&bytes, &profile).unwrap();
            store.import(&rows, name, at).unwrap();
        }
    }

    /// Copy a folder tree.
    pub fn copy_data(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let target = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_data(&e.path(), &target);
            } else {
                std::fs::copy(e.path(), &target).unwrap();
            }
        }
    }

    /// A temp copy of the fixture data folder plus an imported store (an
    /// acknowledgement writes the copy's run log, never the fixtures).
    pub fn env() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        copy_data(&fixtures().join("data"), &data);
        // Where the server keeps it: writes go only there.
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        let db = data.join("_europenny").join("europenny.db");
        import_fixtures(&db);
        let mut settings = Settings::new(data);
        settings.db_path = db;
        Env {
            settings,
            cache: BankCache::new(),
            run: crate::context::ServerRun::new(),
            _tmp: tmp,
        }
    }

    /// A temp copy of the fixture data folder, no store: a tool that takes
    /// the write lock or writes touches the copy, never the fixtures.
    pub fn env_without_bank() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        copy_data(&fixtures().join("data"), &data);
        let mut settings = Settings::new(data);
        settings.db_path = tmp.path().join("missing.db");
        Env {
            settings,
            cache: BankCache::new(),
            run: crate::context::ServerRun::new(),
            _tmp: tmp,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    #[test]
    fn a_server_run_counts_sheet_writes_up_to_the_limit() {
        let run = ServerRun::new();
        assert!(run.reserve(2) && run.reserve(2));
        assert!(!run.reserve(2));
        assert_eq!(run.written(), 2);
        run.release();
        assert_eq!(run.written(), 1);
        assert!(run.reserve(2));
        // Concurrent reservations never pass the limit.
        let run = Arc::new(ServerRun::new());
        let granted: usize = (0..8)
            .map(|_| {
                let r = Arc::clone(&run);
                std::thread::spawn(move || (0..10).filter(|_| r.reserve(20)).count())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .sum();
        assert_eq!(granted, 20);
        assert!(!run.reserve(0));
        let empty = ServerRun::new();
        empty.release();
        assert_eq!(empty.written(), 0);
    }

    /// Without a flag the `user` level's names come from `[person] alias`.
    #[test]
    fn the_person_alias_comes_from_the_settings_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        std::fs::write(
            tmp.path().join("_europenny/europenny.toml"),
            "[person]\nalias = [\"Anna\"]\n",
        )
        .unwrap();
        let mut s = Settings::new(tmp.path());
        assert_eq!(s.config().user_aliases(), ["Anna".to_string()]);
        s.user_aliases.push("Ben".into());
        assert_eq!(s.config().user_aliases(), ["Ben".to_string()]);
    }

    #[test]
    fn settings_defaults_and_config() {
        let mut s = Settings::new("data");
        assert_eq!(
            s.db_path,
            Path::new("data").join("_europenny").join("europenny.db")
        );
        assert_eq!(s.sheets_dir, "sheets");
        s.user_aliases.push("Anna".into());
        s.sheets_dir = "papiere".into();
        let cfg = s.config();
        assert_eq!(cfg.sheets_dir(), "papiere");
        assert_eq!(cfg.user_aliases(), ["Anna".to_string()]);
        assert_eq!(s.inbox_dir, "inbox");
        assert_eq!(s.profile, ToolProfile::Full);
        assert_eq!(s.run_limit, DEFAULT_RUN_LIMIT);
        s.inbox_dir = "post".into();
        let ic = s.intake();
        assert_eq!(ic.inbox_path(), Path::new("data").join("post"));
        assert_eq!(ic.facts.sheets_dir(), "papiere");
    }

    #[test]
    fn missing_store_is_not_an_error_and_is_not_created() {
        let env = env_without_bank();
        let ctx = env.ctx();
        assert!(matches!(ctx.bank(), Ok(BankState::Missing(_))));
        assert!(!env.settings.db_path.exists());
        assert!(NO_BANK.contains("no bank data has been imported"));
        assert_eq!(
            no_data_message(Path::new("a\\b")),
            "data folder not found: a/b"
        );
    }

    #[test]
    fn store_that_is_a_folder_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = Settings::new(fixtures().join("data"));
        settings.db_path = tmp.path().to_path_buf();
        let cache = BankCache::new();
        let ctx = Ctx {
            settings: &settings,
            today: d("2026-12-04"),
            now: String::new(),
            cache: &cache,
            run: &crate::context::ServerRun::new(),
        };
        assert!(ctx.bank().err().unwrap().contains("is not a file"));
    }

    /// An empty store file is "no bank data" and stays empty: reading never
    /// creates a schema.
    #[test]
    fn an_empty_store_file_is_no_bank_data() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = Settings::new(fixtures().join("data"));
        settings.db_path = tmp.path().join("europenny.db");
        std::fs::write(&settings.db_path, b"").unwrap();
        let cache = BankCache::new();
        let ctx = Ctx {
            settings: &settings,
            today: d("2026-12-04"),
            now: String::new(),
            cache: &cache,
            run: &crate::context::ServerRun::new(),
        };
        assert!(matches!(ctx.bank(), Ok(BankState::Missing(_))));
        assert_eq!(std::fs::metadata(&settings.db_path).unwrap().len(), 0);
    }

    #[test]
    fn open_bank_reads_bookings_imports_and_findings() {
        let env = env();
        let BankState::Open(bank) = env.ctx().bank().unwrap() else {
            panic!("store expected");
        };
        assert_eq!(bank.latest_booking().unwrap().to_string(), "2026-11-30");
        let last = bank.last_import().unwrap().unwrap();
        assert_eq!(last.source_file, "musterbank-west-2026-07-to-2026-11.csv");
        let list = bank.findings(bank_date(d("2026-12-04")).unwrap()).unwrap();
        assert!(list.iter().any(|f| f.counterparty.contains("Streamflix")));
    }

    #[test]
    fn cache_is_reused_until_the_store_changes() {
        let env = env();
        let ctx = env.ctx();
        let open = || match ctx.bank().unwrap() {
            BankState::Open(b) => b,
            BankState::Missing(_) => panic!("store expected"),
        };
        let first = open();
        let as_of = bank_date(d("2026-12-04")).unwrap();
        let _ = first.findings(as_of).unwrap();
        assert!(first.data.has_findings(as_of));
        // Same store: the same data, series and findings.
        let second = open();
        assert!(Arc::ptr_eq(&first.data, &second.data));
        assert!(second.data.has_findings(as_of));
        // Reading opens the store read-only: it cannot be written through.
        let f = second.findings(as_of).unwrap().remove(0);
        assert!(
            second
                .store
                .answer(
                    &f,
                    europenny_bank::FindingState::Seen,
                    Some("done"),
                    "2026-12-04T09:00:00Z"
                )
                .is_err()
        );
        // An answer written to the store changes the key.
        let (BankState::Open(writer), _) = ctx.bank_for_writing().unwrap() else {
            panic!("store expected");
        };
        writer
            .store
            .answer(
                &f,
                europenny_bank::FindingState::Seen,
                Some("done"),
                "2026-12-04T09:00:00Z",
            )
            .unwrap();
        drop((first, second, writer));
        let third = open();
        assert!(!third.data.has_findings(as_of));
        // An explicit invalidation forgets the data.
        assert!(env.cache.is_warm());
        env.cache.invalidate();
        assert!(!env.cache.is_warm());
        // Another import changes the key too.
        let fourth = open();
        drop((third, fourth));
        import_fixtures(&env.settings.db_path);
        let fifth = open();
        assert!(!fifth.data.has_findings(as_of));
        assert_eq!(fifth.txns().len(), 243);
    }

    #[test]
    fn findings_for_an_earlier_date_detect_again() {
        let data = BankData::new(match env().ctx().bank().unwrap() {
            BankState::Open(b) => b.txns().to_vec(),
            BankState::Missing(_) => panic!("store expected"),
        });
        let early = data.findings(Date::parse_iso("2026-03-01").unwrap(), &[]);
        let late = data.findings(Date::parse_iso("2026-12-04").unwrap(), &[]);
        assert_ne!(early, late);
        assert_eq!(
            early,
            europenny_bank::findings(
                &data.txns,
                Date::parse_iso("2026-03-01").unwrap(),
                &FindingsConfig::default()
            )
        );
        assert!(!data.detection().series.is_empty());
    }

    #[test]
    fn the_horizon_is_cached_and_equals_the_library() {
        let data = BankData::new(match env().ctx().bank().unwrap() {
            BankState::Open(b) => b.txns().to_vec(),
            BankState::Missing(_) => panic!("store expected"),
        });
        let cfg = FindingsConfig::default();
        for as_of in ["2026-03-01", "2027-01-15"] {
            let as_of = Date::parse_iso(as_of).unwrap();
            assert!(!data.has_findings(as_of));
            let h = data.horizon(as_of, &[]);
            assert!(data.has_findings(as_of));
            assert!(Arc::ptr_eq(
                &data.assessment(as_of, &[]),
                &data.assessment(as_of, &[])
            ));
            assert_eq!(h, europenny_bank::data_horizon(&data.txns, as_of, &cfg));
        }
        let late = data.horizon(Date::parse_iso("2027-01-15").unwrap(), &[]);
        assert_eq!(
            late.data_ends.map(|d| d.to_string()).as_deref(),
            Some("2026-11-30")
        );
        assert!(late.line().is_some());
        // Other answers are another entry.
        let as_of = Date::parse_iso("2026-12-04").unwrap();
        let plain = data.assessment(as_of, &[]);
        let ack = Answer::to(
            &plain.findings[0],
            europenny_bank::FindingState::Explained,
            Some("known"),
            "2026-12-04T09:00:00Z",
        );
        let acked = data.assessment(as_of, std::slice::from_ref(&ack));
        assert!(!Arc::ptr_eq(&plain, &acked));
        let id = &plain.findings[0].id;
        let of = |a: &Assessment| a.findings.iter().find(|f| &f.id == id).cloned().unwrap();
        assert!(of(&plain).answered.is_none() && of(&acked).answered.is_some());
        assert!(Arc::ptr_eq(&acked, &data.assessment(as_of, &[ack])));
    }

    #[test]
    fn facts_load_and_missing_folder() {
        let env = env();
        assert!(env.ctx().facts().unwrap().sheets().len() > 5);
        let settings = Settings::new("no/such/folder");
        let cache = BankCache::new();
        let ctx = Ctx {
            settings: &settings,
            today: d("2026-12-04"),
            now: String::new(),
            cache: &cache,
            run: &crate::context::ServerRun::new(),
        };
        assert!(ctx.facts().err().unwrap().contains("data folder not found"));
    }

    /// The sheets are read once, and again after a sheet, the vocabulary or
    /// the settings changed.
    /// Another program holds a sheet during one call: the next call has it,
    /// though neither its size nor its time changed.
    #[test]
    #[cfg(windows)]
    fn a_load_with_a_locked_file_is_not_kept() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let env = env();
        let ctx = env.ctx();
        let all = ctx.facts().unwrap().sheets().len();
        let fresh = ServerRun::new();
        let ctx = Ctx { run: &fresh, ..ctx };
        let path = {
            let fb = env.ctx().facts().unwrap();
            env.settings.data_dir.join(&fb.sheets()[0].path)
        };
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        assert_eq!(ctx.facts().unwrap().sheets().len(), all - 1);
        drop(held);
        assert_eq!(ctx.facts().unwrap().sheets().len(), all);
        // A whole load is kept.
        assert!(Arc::ptr_eq(&ctx.facts().unwrap(), &ctx.facts().unwrap()));
    }

    #[test]
    fn facts_are_kept_until_something_they_depend_on_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let settings = Settings::new(data);
        let sheet = format!("wohnen/{}/2026/a.md", settings.sheets_dir);
        std::fs::create_dir_all(data.join(&sheet).parent().unwrap()).unwrap();
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        let cache = BankCache::new();
        let run = ServerRun::new();
        let ctx = Ctx {
            settings: &settings,
            today: d("2026-12-04"),
            now: String::new(),
            cache: &cache,
            run: &run,
        };
        let mut last = ctx.facts().unwrap();
        for (file, text) in [
            (sheet.as_str(), "---\nid: a\n---\n"),
            (sheet.as_str(), "---\nid: a\ntitle: A\n---\n"),
            ("_europenny/vocab.toml", "# mine\n"),
            (
                "_europenny/europenny.toml",
                "[person]\nalias = [\"anna\"]\n",
            ),
        ] {
            assert!(Arc::ptr_eq(&last, &ctx.facts().unwrap()));
            std::fs::write(data.join(file), text).unwrap();
            let now = ctx.facts().unwrap();
            assert!(!Arc::ptr_eq(&last, &now), "{file}");
            last = now;
        }
        let base = FactBase::load(data, &settings.config()).unwrap();
        assert_eq!(last.load_issues().len(), base.load_issues().len());
    }

    #[test]
    fn dates_parse_or_explain() {
        let env = env_without_bank();
        let ctx = env.ctx();
        assert_eq!(ctx.as_of(None).unwrap(), d("2026-12-04"));
        assert_eq!(ctx.as_of(Some("2026-01-31")).unwrap(), d("2026-01-31"));
        assert!(
            ctx.as_of(Some("31.01.2026"))
                .unwrap_err()
                .contains("as_of must be a date")
        );
        assert!(
            parse_date("2026-02-30", "from")
                .unwrap_err()
                .contains("from")
        );
        assert_eq!(
            bank_date(d("2026-02-28")).unwrap().to_string(),
            "2026-02-28"
        );
        assert_eq!(display(Path::new("a\\b")), "a/b");
    }
}
