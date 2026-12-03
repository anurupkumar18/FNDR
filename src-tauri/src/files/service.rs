//! Files search while FNDR runs (ADR 039): one worker thread keeps the
//! index in step with the chosen folders, and searches are answered from the
//! same index file.
//!
//! - A folder watcher marks the index dirty; the worker syncs (metadata only)
//!   a few seconds after things go quiet, so a new file is searchable soon.
//! - Reading waits while the person paused it, outside their indexing hours
//!   for a big backlog, or while [`Hooks::hold`] says so (FNDR paused, memory
//!   pressure, Qwen holding the model lock).
//! - The model helper with its media encoders runs only while there is work
//!   and quits when the work is done. Searches start a text-only helper (310
//!   MB) that, with the loaded vectors, is let go after a few idle minutes.
//!
//! Status goes out through [`Hooks::emit`] as counts and a state, never file
//! names or contents.

use super::helper::FilesHelper;
use super::indexer::{self, IndexRun, Tools};
use super::reader::FilesReader;
use super::searcher::{self, FileHit, SearchOptions, Searcher};
use super::settings::FilesSettings;
use super::store::{FilesStore, IndexCounts};
use super::{crawl, model, rules, FileKind};
use parking_lot::{Condvar, Mutex, RwLock};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Files read per batch before the worker looks at holds and settings again.
const BATCH: usize = 4;
/// Pinned model and preprocessing space for Files, not the memory vector space.
const VECTOR_CONTRACT: &str =
    "embeddinggemma2-bfcd298-q8-text2188ac1d-media-c4a8a526-vector1-dim768-l2-prompts1";
/// A sync this long after the last change the watcher saw.
const QUIET: Duration = Duration::from_secs(3);
/// How often an idle worker looks around anyway.
const TICK: Duration = Duration::from_secs(60);
/// How soon a worker held by FNDR (its model busy, memory short) looks again:
/// those holds pass in seconds.
const HOLD_RETRY: Duration = Duration::from_secs(5);
/// Search's model and vectors go after this long unused.
const SEARCH_IDLE: Duration = Duration::from_secs(5 * 60);
/// A backlog bigger than this waits for the indexing hours and for power; a
/// few new files are read at once, they take seconds.
const BIG_BACKLOG: i64 = 50;

/// What the app supplies: FNDR's own reasons to wait, a clock, the Mac's
/// power, a status sink.
pub struct Hooks {
    /// Evaluates the current app blocklist, including the resolved path.
    pub path_allowed: Box<dyn Fn(&Path) -> bool + Send + Sync>,
    /// Why reading must wait now, or `None`.
    pub hold: Box<dyn Fn() -> Option<String> + Send + Sync>,
    /// Local time, in minutes after midnight.
    pub minute: Box<dyn Fn() -> u16 + Send + Sync>,
    pub power: Box<dyn Fn() -> Power + Send + Sync>,
    pub emit: Box<dyn Fn(&FilesStatus) + Send + Sync>,
    pub source_changed: Box<dyn Fn() + Send + Sync>,
}

/// The Mac's power, for DigUp's power policy: a big catch-up waits in Low
/// Power Mode, while the Mac is warm, and on battery when the person said so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Power {
    pub low_power_mode: bool,
    /// Thermal state serious or critical.
    pub warm: bool,
    pub on_battery: bool,
}

impl Power {
    /// Why a big catch-up waits, or `None`.
    pub fn blocker(self, index_on_battery: bool) -> Option<&'static str> {
        if self.low_power_mode {
            Some("waiting while Low Power Mode is on")
        } else if self.warm {
            Some("waiting while the Mac is warm")
        } else if self.on_battery && !index_on_battery {
            Some("waiting for power: on battery")
        } else {
            None
        }
    }
}

/// The helper programs, found once at start.
#[derive(Debug, Clone, Default)]
pub struct Programs {
    pub helper: Option<PathBuf>,
    pub reader: Option<PathBuf>,
}

impl Programs {
    pub fn locate() -> Self {
        Self {
            helper: super::helper::locate(),
            reader: super::reader::locate(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesState {
    Off,
    NeedsModel,
    Indexing,
    Paused,
    WaitingForHours,
    Held,
    Idle,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilesStatus {
    pub state: FilesState,
    /// Why it holds or failed, in a few words. Never a file name.
    pub detail: Option<String>,
    /// Files and code together.
    pub counts: IndexCounts,
    /// Code alone, for its own status line.
    pub code_counts: IndexCounts,
    /// The code index on disk, for "turning code search off deletes N MB".
    pub code_bytes: u64,
    pub model_ready: bool,
    pub helper_found: bool,
    pub reader_found: bool,
}

/// A chosen folder as Settings shows it.
#[derive(Debug, Clone, Serialize)]
pub struct FolderInfo {
    pub folder: String,
    pub reach: super::folders::Reach,
    #[serde(flatten)]
    pub counts: super::store::FolderCounts,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilesSearch {
    pub hits: Vec<FileHit>,
    /// The first `strong` hits are strong; the rest fold under "weaker matches".
    pub strong: usize,
    /// False when the search used words only (no model yet, or it would not start).
    pub meaning: bool,
    pub semantic_status: SemanticStatus,
    pub observation_coverage_incomplete: bool,
    pub policy_stamp: Option<crate::privacy::policy::PolicyStamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticStatus {
    WordsOnly,
    Ready,
    IndexContractUnknown,
    HelperContractMismatch,
    HelperUnavailable,
    ObservationFilterUnsupported,
}

#[derive(Default)]
struct Signal {
    dirty: bool,
    wake: bool,
    stop: bool,
    changed_at: Option<Instant>,
}

/// One index's file and loaded vectors, for searching.
#[derive(Default)]
struct IndexSide {
    store: Option<FilesStore>,
    searcher: Option<(Searcher, u64)>,
}

#[derive(Default)]
struct SearchSide {
    /// The Files index, then the code index.
    indexes: [IndexSide; 2],
    last_used: Option<Instant>,
}

/// Query inference never holds the index/search snapshot lock.
#[derive(Default)]
struct QuerySide {
    helper: Option<FilesHelper>,
    last_used: Option<Instant>,
}

pub struct FilesService {
    app_data_dir: PathBuf,
    settings: RwLock<FilesSettings>,
    status: RwLock<FilesStatus>,
    signal: Mutex<Signal>,
    wakeup: Condvar,
    /// Bumped whenever the index changes, so search reloads its vectors.
    generation: AtomicU64,
    search_side: Mutex<SearchSide>,
    query_side: Mutex<QuerySide>,
    /// Serializes worker writes, settings changes and index deletion.
    worker: Mutex<()>,
    watcher: Mutex<Option<(Vec<PathBuf>, notify::RecommendedWatcher)>>,
    programs: Programs,
    hooks: Hooks,
}

fn known_vector_contract(path: &Path) -> bool {
    use rusqlite::OptionalExtension;
    rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|db| {
            db.query_row(
                "SELECT value FROM meta WHERE key = 'vector_contract'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
        })
        .ok()
        .flatten()
        .as_deref()
        == Some(VECTOR_CONTRACT)
}

impl FilesService {
    pub fn index_path(app_data_dir: &Path) -> PathBuf {
        app_data_dir.join("files").join("index.sqlite")
    }

    /// Code has an index of its own and never shows up in other searches.
    pub fn code_index_path(app_data_dir: &Path) -> PathBuf {
        app_data_dir.join("files").join("code.sqlite")
    }

    /// Loads the settings and starts the worker thread.
    pub fn start(app_data_dir: PathBuf, programs: Programs, hooks: Hooks) -> Arc<Self> {
        let settings = FilesSettings::load(&app_data_dir);
        let service = Arc::new(Self {
            status: RwLock::new(FilesStatus {
                state: FilesState::Off,
                detail: None,
                counts: IndexCounts::default(),
                code_counts: IndexCounts::default(),
                code_bytes: 0,
                model_ready: model::missing(&model::dir(&app_data_dir)).is_empty(),
                helper_found: programs.helper.is_some(),
                reader_found: programs.reader.is_some(),
            }),
            app_data_dir,
            settings: RwLock::new(settings),
            signal: Mutex::new(Signal {
                dirty: true,
                wake: true,
                ..Signal::default()
            }),
            wakeup: Condvar::new(),
            generation: AtomicU64::new(0),
            search_side: Mutex::new(SearchSide::default()),
            query_side: Mutex::new(QuerySide::default()),
            worker: Mutex::new(()),
            watcher: Mutex::new(None),
            programs,
            hooks,
        });
        let worker = Arc::clone(&service);
        std::thread::Builder::new()
            .name("files-index".into())
            .spawn(move || worker.run())
            .expect("spawn the Files worker");
        service
    }

    /// The chosen folders: whether each can be read, its files by kind, and how many are read.
    pub fn folders(&self) -> Vec<FolderInfo> {
        let settings = self.settings.read().clone();
        let store = self
            .index_file()
            .exists()
            .then(|| FilesStore::open(&self.index_file()).ok())
            .flatten();
        settings
            .folders
            .iter()
            .map(|folder| FolderInfo {
                folder: folder.clone(),
                reach: super::folders::reach(Path::new(folder)),
                counts: store
                    .as_ref()
                    .and_then(|store| store.folder_counts(folder).ok())
                    .unwrap_or_default(),
            })
            .collect()
    }

    pub fn settings(&self) -> FilesSettings {
        self.settings.read().clone()
    }

    /// Saves new settings and has the worker look again. Folders the person
    /// stopped searching leave the index.
    pub fn set_settings(&self, settings: FilesSettings) -> Result<(), String> {
        let _worker = self.worker.lock();
        settings
            .save(&self.app_data_dir)
            .map_err(|error| error.to_string())?;
        let (dropped, dropped_code): (Vec<String>, Vec<String>) = {
            let old = self.settings.read();
            let gone = |old: &[String], new: &[String]| -> Vec<String> {
                old.iter()
                    .filter(|folder| !new.contains(folder))
                    .cloned()
                    .collect()
            };
            (
                gone(&old.folders, &settings.folders),
                gone(&old.code_folders, &settings.code_folders),
            )
        };
        *self.settings.write() = settings;
        // Exclusions are part of the watcher's event filter too.
        *self.watcher.lock() = None;
        for (file, folders) in [
            (self.index_file(), dropped),
            (self.code_index_file(), dropped_code),
        ] {
            if folders.is_empty() || !file.exists() {
                continue;
            }
            let store = FilesStore::open(&file).map_err(|error| error.to_string())?;
            for folder in folders {
                store
                    .remove_folder(&folder)
                    .map_err(|error| error.to_string())?;
            }
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        self.poke(true);
        Ok(())
    }

    pub fn status(&self) -> FilesStatus {
        let mut status = self.status.read().clone();
        status.model_ready = self.model_ready();
        status
    }

    /// The model files are in place (after a download, say): look again.
    pub fn models_changed(&self) {
        self.poke(false);
    }

    /// Deletes the whole index (the person turned Files search off and asked to forget it).
    pub fn forget(&self) -> Result<(), String> {
        let _worker = self.worker.lock();
        if self.settings.read().enabled {
            return Err("Turn Files search off before forgetting its index.".into());
        }
        let mut side = self.search_side.lock();
        *side = SearchSide::default();
        for file in [self.index_file(), self.code_index_file()] {
            for suffix in ["", "-wal", "-shm"] {
                let path = PathBuf::from(format!("{}{suffix}", file.display()));
                if path.exists() {
                    std::fs::remove_file(path).map_err(|error| error.to_string())?;
                }
            }
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        // Never wait for an in-flight helper while holding the index lock.
        drop(side);
        *self.query_side.lock() = QuerySide::default();
        self.poke(true);
        Ok(())
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.signal.lock().stop
    }

    pub fn stop(&self) {
        self.signal.lock().stop = true;
        self.wakeup.notify_all();
    }

    fn poke(&self, dirty: bool) {
        let mut signal = self.signal.lock();
        signal.wake = true;
        signal.dirty |= dirty;
        self.wakeup.notify_all();
    }

    fn index_file(&self) -> PathBuf {
        Self::index_path(&self.app_data_dir)
    }

    fn code_index_file(&self) -> PathBuf {
        Self::code_index_path(&self.app_data_dir)
    }

    fn model_dir(&self) -> PathBuf {
        model::dir(&self.app_data_dir)
    }

    fn model_ready(&self) -> bool {
        model::missing(&self.model_dir()).is_empty()
    }

    /// Whether `path` is in the Files index (or the code index): what surfaces may open, reveal, copy or preview.
    pub fn is_indexed(&self, path: &str) -> bool {
        [self.index_file(), self.code_index_file()]
            .iter()
            .enumerate()
            .any(|(side, file)| {
                file.exists()
                    && FilesStore::open(file)
                        .map(|store| self.source_is_current(&store, path, side == 1))
                        .unwrap_or(false)
            })
    }

    fn source_is_current(&self, store: &FilesStore, path: &str, code: bool) -> bool {
        let settings = self.settings.read().clone();
        if !settings.enabled || !(self.hooks.path_allowed)(Path::new(path)) {
            return false;
        }
        let options = super::IndexOptions {
            code,
            ..settings.index_options()
        };
        let roots = if code {
            &settings.code_folders
        } else {
            &settings.folders
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let Some(metadata) = roots.iter().find_map(|root| {
            crawl::source_metadata(Path::new(path), Path::new(root), &options, &home)
        }) else {
            return false;
        };
        let current = crawl::facts(path.to_string(), FileKind::Doc, &metadata);
        store
            .db
            .query_row(
                "SELECT size, mtime, inode, device FROM files WHERE path = ?",
                [path],
                |row| {
                    Ok(row.get::<_, i64>(0)? == current.size
                        && row.get::<_, f64>(1)? == current.mtime
                        && row.get::<_, i64>(2)? == current.inode as i64
                        && row.get::<_, i64>(3)? == current.device as i64)
                },
            )
            .unwrap_or(false)
    }

    /// Crawl with the live blocklist before any type-sniffing reads. The
    /// indexer's unfiltered sync remains available to offline evaluation.
    fn sync(
        &self,
        store: &FilesStore,
        roots: &[PathBuf],
        options: &super::IndexOptions,
        home: &Path,
    ) -> rusqlite::Result<()> {
        let allowed = |path: &Path| (self.hooks.path_allowed)(path);
        let report = if options.code {
            crawl::crawl_code_filtered(roots, options, home, &allowed)
        } else {
            crawl::crawl_filtered(roots, options, home, &allowed)
        };
        let mut found = HashSet::new();
        for facts in &report.candidates {
            let (id, needs_reading) = store.upsert_file(facts)?;
            if needs_reading {
                store.add_name(id, &facts.path)?;
            }
            found.insert(facts.path.clone());
        }
        // An unavailable selected volume is not evidence of deletion. Its
        // cached rows stay hidden by source_is_current until it returns.
        let unavailable: Vec<&PathBuf> = roots
            .iter()
            .filter(|root| std::fs::read_dir(root).is_err())
            .collect();
        // Removed roots still lose their entries immediately.
        let paths: Vec<(i64, String)> = store
            .db
            .prepare("SELECT id, path FROM files")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path) in paths {
            if !found.contains(&path)
                && !unavailable
                    .iter()
                    .any(|root| Path::new(&path).starts_with(root))
            {
                store.remove_file(id)?;
            }
        }
        Ok(())
    }

    /// The text a hit matched in (a page, a stretch of a document, the lines
    /// of code), when segment `segment` is the file at `path`'s.
    pub fn passage(
        &self,
        path: &str,
        segment: i64,
        provenance: Option<&crate::storage::schema::EvidenceProvenance>,
    ) -> Option<String> {
        let provenance =
            provenance.filter(|p| p.contract_version == 1 && p.dependencies.is_empty())?;
        let revision = serde_json::to_string(&provenance.revision).ok()?;
        [self.index_file(), self.code_index_file()]
            .iter()
            .enumerate()
            .filter(|(_, file)| file.exists())
            .filter_map(|(side, file)| FilesStore::open(file).ok().map(|store| (side, store)))
            .find_map(|(side, store)| {
                if !self.source_is_current(&store, path, side == 1) { return None; }
                let found: Option<(String, String, Option<f64>, Option<f64>)> = store.db.query_row(
                    "SELECT coalesce(fts.original, fts.body), s.kind, s.loc, s.loc_end
                     FROM segments s JOIN fts ON fts.rowid = s.id
                     JOIN files f ON f.id = s.file
                     JOIN observations o ON o.id = s.observation_id AND o.file = f.id
                     JOIN meta m ON m.key = 'index_namespace'
                     WHERE s.id = ? AND f.path = ? AND f.resource_uuid = ? AND m.value = ?
                       AND o.id = ? AND o.revision_json = ? AND o.observed_at_ms = ? AND o.acquisition = ?",
                    rusqlite::params![segment, path, provenance.resource_id, provenance.source_namespace,
                        provenance.observation_id, revision, provenance.observed_at_ms, provenance.acquisition],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                ).ok();
                let (text, kind, start, end) = found?;
                let expected = crate::storage::schema::EvidenceAnchor::FileSegment {
                    version: 1,
                    coordinate_basis: searcher::segment_coordinate_basis(&kind).into(),
                    segment_kind: kind,
                    start: start.map(|value| value.to_string()),
                    end: end.map(|value| value.to_string()),
                };
                if provenance.anchor != expected { return None; }
                self.source_is_current(&store, path, side == 1).then_some(text)
            })
    }

    pub fn app_data_dir(&self) -> &Path {
        &self.app_data_dir
    }

    pub fn programs(&self) -> &Programs {
        &self.programs
    }

    // ── Search ──────────────────────────────────────────────────────────────

    /// Files matching `query`, best first. `kinds` narrows to some kinds.
    /// `code: ...` searches the code index and nothing else; `file: ...` files only.
    /// Blocking: call it from a blocking thread.
    /// `words_only` is the instant search while typing: no model, and the last
    /// word matches as the start of longer ones (it is probably half typed).
    pub fn search(
        &self,
        query: &str,
        kinds: Option<HashSet<FileKind>>,
        limit: usize,
        words_only: bool,
    ) -> Result<FilesSearch, String> {
        let nothing = || FilesSearch {
            hits: Vec::new(),
            strong: 0,
            meaning: false,
            semantic_status: SemanticStatus::WordsOnly,
            observation_coverage_incomplete: false,
            policy_stamp: None,
        };
        if !self.settings.read().enabled {
            return Ok(nothing());
        }
        let code_text = super::code_query_text(query);
        let code = code_text.is_some();
        let text = code_text
            .or_else(|| super::file_query_text(query))
            .unwrap_or(query)
            .trim();
        let file = if code {
            self.code_index_file()
        } else {
            self.index_file()
        };
        if text.is_empty() || !file.exists() {
            return Ok(nothing());
        }
        // A model startup or query may take seconds. Words-only requests
        // must still reach the index while the helper is busy.
        let (mut vector, mut semantic_status) = if words_only {
            (None, SemanticStatus::WordsOnly)
        } else if !known_vector_contract(&file) {
            (None, SemanticStatus::IndexContractUnknown)
        } else {
            match self.query_vector(text, code) {
                Ok(vector) => (Some(vector), SemanticStatus::Ready),
                Err(error) if error.contains("vector contract") => {
                    (None, SemanticStatus::HelperContractMismatch)
                }
                Err(_) => (None, SemanticStatus::HelperUnavailable),
            }
        };
        let mut side = self.search_side.lock();
        // Consent or the index may have changed while inference was waiting.
        // Read the generation only now, so a stale vector snapshot is reloaded.
        if !self.settings.read().enabled || !file.exists() {
            return Ok(nothing());
        }
        side.last_used = Some(Instant::now());
        let generation = self.generation.load(Ordering::SeqCst);
        {
            let index = &mut side.indexes[usize::from(code)];
            if index.store.is_none() {
                index.store = Some(FilesStore::open(&file).map_err(|error| error.to_string())?);
            }
            if index
                .searcher
                .as_ref()
                .is_none_or(|(_, seen)| *seen != generation)
            {
                let store = index.store.as_ref().expect("opened above");
                index.searcher = Some((
                    Searcher::load(store).map_err(|error| error.to_string())?,
                    generation,
                ));
            }
        }
        let options = SearchOptions {
            kinds,
            limit,
            prefix_last: words_only,
            code,
            word_weight: if code {
                searcher::CODE_WORD_WEIGHT
            } else {
                searcher::WORD_WEIGHT
            },
            ..SearchOptions::default()
        };
        let index = &side.indexes[usize::from(code)];
        let store = index.store.as_ref().expect("opened above");
        if vector.is_some()
            && store
                .meta("vector_contract")
                .map_err(|error| error.to_string())?
                .as_deref()
                != Some(VECTOR_CONTRACT)
        {
            vector = None;
            semantic_status = SemanticStatus::IndexContractUnknown;
        }
        let (searcher, _) = index.searcher.as_ref().expect("loaded above");
        let store = index.store.as_ref().expect("opened above");
        let mut hits = searcher
            .search(store, text, vector.as_deref(), &options)
            .map_err(|error| error.to_string())?;
        hits.retain(|hit| self.source_is_current(store, &hit.path, code));
        let strong = searcher::strong_count(&hits, 0.5);
        Ok(FilesSearch {
            hits,
            strong,
            meaning: vector.is_some(),
            semantic_status,
            observation_coverage_incomplete: false,
            policy_stamp: None,
        })
    }

    /// The query's vector from a text-only helper, started on first use. `None`
    /// (words only) when the model or the helper is missing or fails.
    fn query_vector(&self, text: &str, code: bool) -> Result<Vec<f32>, String> {
        let mut side = self.query_side.lock();
        if !self.settings.read().enabled {
            return Err("Files disabled".into());
        }
        side.last_used = Some(Instant::now());
        if side.helper.is_none() {
            let program = self
                .programs
                .helper
                .as_ref()
                .ok_or("Files helper unavailable")?;
            let text_model = self.model_dir().join(model::TEXT.name);
            if !text_model.is_file() {
                return Err("Files model unavailable".into());
            }
            match FilesHelper::start(program, &text_model, None) {
                Ok(helper) => side.helper = Some(helper),
                Err(error) => {
                    tracing::warn!("Files search runs on words only: {error}");
                    return Err(error);
                }
            }
        }
        // Helper startup can outlive a settings change too.
        if !self.settings.read().enabled {
            side.helper = None;
            return Err("Files disabled".into());
        }
        let vector = match side
            .helper
            .as_mut()
            .expect("started above")
            .embed_query(text, code)
        {
            Ok(vector) => Ok(vector),
            Err(error) => {
                tracing::warn!("Files search query embedding failed: {error}");
                side.helper = None; // started again next time
                Err(error)
            }
        };
        side.last_used = Some(Instant::now());
        vector
    }

    fn release_idle_search(&self) {
        {
            let mut side = self.search_side.lock();
            if side
                .last_used
                .is_some_and(|used| used.elapsed() > SEARCH_IDLE)
            {
                *side = SearchSide::default();
            }
        }
        // A busy model must not stall the worker or keep the index lock held.
        if let Some(mut side) = self.query_side.try_lock() {
            if side
                .last_used
                .is_some_and(|used| used.elapsed() > SEARCH_IDLE)
            {
                *side = QuerySide::default();
            }
        }
    }

    // ── The worker ──────────────────────────────────────────────────────────

    fn run(self: Arc<Self>) {
        let mut tools: Option<(FilesHelper, Option<FilesReader>)> = None;
        loop {
            {
                let held = self.status.read().state == FilesState::Held;
                let mut signal = self.signal.lock();
                if !signal.wake && !signal.stop {
                    self.wakeup
                        .wait_for(&mut signal, if held { HOLD_RETRY } else { TICK });
                }
                if signal.stop {
                    return;
                }
                // Let a burst of changes settle before syncing; the wake stays, so the
                // sync follows the quiet at once instead of the next tick.
                if signal.changed_at.is_some_and(|at| at.elapsed() < QUIET) {
                    signal.wake = true;
                    drop(signal);
                    std::thread::sleep(QUIET);
                    continue;
                }
                signal.wake = false;
            }
            self.release_idle_search();
            match self.pass(&mut tools) {
                Ok(more) => {
                    if more {
                        self.signal.lock().wake = true;
                    } else {
                        tools = None; // the model quits when the work is done
                    }
                }
                Err(error) => {
                    tools = None;
                    self.set_status(FilesState::Error, Some(error));
                }
            }
        }
    }

    /// One look: sync if needed, then read one batch. `Ok(true)` when more work remains now.
    fn pass(
        self: &Arc<Self>,
        tools: &mut Option<(FilesHelper, Option<FilesReader>)>,
    ) -> Result<bool, String> {
        let _worker = self.worker.lock();
        if self.signal.lock().stop {
            return Ok(false);
        }
        let settings = self.settings.read().clone();
        if !settings.enabled {
            *self.watcher.lock() = None;
            self.set_status(FilesState::Off, None);
            return Ok(false);
        }
        let code_roots: Vec<PathBuf> = settings.code_folders.iter().map(PathBuf::from).collect();
        self.watch(&[settings.roots(), code_roots.clone()].concat());
        let files_store =
            FilesStore::open(&self.index_file()).map_err(|error| error.to_string())?;
        let code_store =
            FilesStore::open(&self.code_index_file()).map_err(|error| error.to_string())?;
        let options = settings.index_options();
        let code_options = super::IndexOptions {
            code: true,
            ..settings.index_options()
        };
        if std::mem::take(&mut self.signal.lock().dirty) {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            self.sync(&files_store, &settings.roots(), &options, &home)
                .map_err(|error| error.to_string())?;
            self.sync(&code_store, &code_roots, &code_options, &home)
                .map_err(|error| error.to_string())?;
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        // Ordinary files first; code after them (it is text only, and quick).
        let files_counts = files_store.counts().map_err(|error| error.to_string())?;
        let files_partial = files_store
            .partial(1)
            .map_err(|error| error.to_string())?
            .len();
        let (store, options, counts, partial) = if files_counts.pending > 0 || files_partial > 0 {
            (&files_store, &options, files_counts, files_partial)
        } else {
            let code_counts = code_store.counts().map_err(|error| error.to_string())?;
            (&code_store, &code_options, code_counts, 0)
        };
        if counts.pending == 0 && partial == 0 {
            self.set_status(FilesState::Idle, None);
            return Ok(false);
        }
        if settings.paused {
            self.set_status(FilesState::Paused, None);
            return Ok(false);
        }
        if !self.model_ready() {
            self.set_status(FilesState::NeedsModel, None);
            return Ok(false);
        }
        if counts.pending > BIG_BACKLOG {
            if !settings.hours.allows((self.hooks.minute)()) {
                let from = settings
                    .hours
                    .resumes_at()
                    .map(|time| format!("from {time}"));
                self.set_status(FilesState::WaitingForHours, from);
                return Ok(false);
            }
            if let Some(why) = (self.hooks.power)().blocker(settings.index_on_battery) {
                self.set_status(FilesState::Held, Some(why.to_string()));
                return Ok(false);
            }
        }
        if let Some(why) = (self.hooks.hold)() {
            self.set_status(FilesState::Held, Some(why));
            return Ok(false);
        }
        let Some(helper_program) = self.programs.helper.as_ref() else {
            self.set_status(
                FilesState::Error,
                Some("the Files helper is not installed".into()),
            );
            return Ok(false);
        };
        if tools.is_none() {
            let dir = self.model_dir();
            let helper = FilesHelper::start(
                helper_program,
                &dir.join(model::TEXT.name),
                Some(&dir.join(model::MEDIA.name)),
            )?;
            let reader = match self
                .programs
                .reader
                .as_ref()
                .map(|program| FilesReader::start(program))
            {
                Some(Ok(reader)) => Some(reader),
                Some(Err(error)) => {
                    tracing::warn!("Files search reads documents only: {error}");
                    None
                }
                None => None,
            };
            *tools = Some((helper, reader));
        }
        let contract = store
            .meta("vector_contract")
            .map_err(|error| error.to_string())?;
        if contract.as_deref() != Some(VECTOR_CONTRACT) {
            if counts.vectors > 0 || contract.is_some() {
                self.set_status(
                    FilesState::Error,
                    Some("Files index needs a rebuild for its vector contract".into()),
                );
                return Ok(false);
            }
            store
                .set_meta("vector_contract", VECTOR_CONTRACT)
                .map_err(|error| error.to_string())?;
        }
        self.set_status(FilesState::Indexing, None);
        // Recheck the next batch after helper startup, which can take seconds.
        let pending = if counts.pending > 0 {
            store.pending(BATCH)
        } else {
            store.partial(1)
        }
        .map_err(|error| error.to_string())?;
        for file in pending {
            if !self.source_is_current(store, &file.path, options.code) {
                store
                    .remove_file(file.id)
                    .map_err(|error| error.to_string())?;
                self.generation.fetch_add(1, Ordering::SeqCst);
                self.poke(true);
                return Ok(true);
            }
        }
        let (helper, reader) = tools.as_mut().expect("started above");
        let scratch = self.app_data_dir.join("files").join("scratch");
        let mut parts = Tools {
            embedder: helper,
            reader: reader
                .as_mut()
                .map(|reader| reader as &mut dyn super::reader::Reader),
            scratch: &scratch,
        };
        let run: IndexRun = if counts.pending > 0 {
            indexer::index_pending(store, &mut parts, options, BATCH)
        } else {
            indexer::continue_long_files(store, &mut parts, options, 1)
        }
        .map_err(|error| error.to_string())?;
        self.generation.fetch_add(1, Ordering::SeqCst);
        // Kinds no reader here can open stay queued; when that is all that is left, stop.
        let progressed = run.done + run.partial + run.skipped + run.failed > 0;
        if !progressed && run.retry > 0 {
            self.set_status(
                FilesState::Held,
                Some("a file changed while reading; retrying".into()),
            );
        } else if !progressed {
            self.set_status(
                FilesState::Idle,
                Some("some files need macOS's readers".into()),
            );
        }
        Ok(progressed)
    }

    /// Watches the chosen folders; a change where the walk goes marks the index dirty.
    fn watch(self: &Arc<Self>, roots: &[PathBuf]) {
        use notify::{RecursiveMode, Watcher};
        let mut current = self.watcher.lock();
        if current
            .as_ref()
            .is_some_and(|(watched, _)| watched == roots)
        {
            return;
        }
        *current = None;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let excluded = self.settings.read().excluded_folders.clone();
        // FSEvents reports canonical paths, even when the selected root uses
        // a system alias such as /var -> /private/var. Map events back into
        // the chosen spelling before applying the same exclusions as the crawl.
        let watched_roots: Vec<_> = roots
            .iter()
            .map(|root| {
                (
                    root.clone(),
                    root.canonicalize().unwrap_or_else(|_| root.clone()),
                )
            })
            .collect();
        // The watcher holds the service weakly, so dropping the service stops it.
        let service = Arc::downgrade(self);
        let mark_dirty = move || {
            let Some(service) = service.upgrade() else {
                return;
            };
            let mut signal = service.signal.lock();
            signal.dirty = true;
            signal.wake = true;
            signal.changed_at = Some(Instant::now());
            service.wakeup.notify_all();
            drop(signal);
            (service.hooks.source_changed)();
        };
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            let relevant = event.paths.iter().any(|path| {
                watched_roots.iter().any(|(root, canonical)| {
                    path.strip_prefix(canonical)
                        .or_else(|_| path.strip_prefix(root))
                        .is_ok_and(|relative| {
                            rules::is_walked(&root.join(relative), root, &home, &excluded)
                        })
                })
            });
            if relevant {
                mark_dirty();
            }
        });
        let Ok(mut watcher) = watcher else { return };
        for root in roots {
            let _ = watcher.watch(root, RecursiveMode::Recursive);
        }
        *current = Some((roots.to_vec(), watcher));
    }

    fn set_status(&self, state: FilesState, detail: Option<String>) {
        let read = |file: PathBuf| -> IndexCounts {
            if !file.exists() {
                return IndexCounts::default();
            }
            FilesStore::open(&file)
                .and_then(|store| store.counts())
                .unwrap_or_default()
        };
        let (files, code) = (read(self.index_file()), read(self.code_index_file()));
        let counts = IndexCounts {
            files: files.files + code.files,
            done: files.done + code.done,
            pending: files.pending + code.pending,
            failed: files.failed + code.failed,
            vectors: files.vectors + code.vectors,
        };
        let code_bytes = ["", "-wal"]
            .iter()
            .filter_map(|suffix| {
                std::fs::metadata(format!("{}{suffix}", self.code_index_file().display())).ok()
            })
            .map(|meta| meta.len())
            .sum();
        let status = FilesStatus {
            state,
            detail,
            counts,
            code_counts: code,
            code_bytes,
            model_ready: self.model_ready(),
            helper_found: self.programs.helper.is_some(),
            reader_found: self.programs.reader.is_some(),
        };
        let changed = {
            let mut current = self.status.write();
            let changed = current.state != status.state
                || current.counts != status.counts
                || current.detail != status.detail
                || current.model_ready != status.model_ready
                || current.code_counts != status.code_counts
                || current.code_bytes != status.code_bytes;
            *current = status.clone();
            changed
        };
        if changed {
            // States and counts only: a file name never goes to the log.
            tracing::info!(
                state = ?status.state,
                detail = status.detail.as_deref().unwrap_or(""),
                done = status.counts.done,
                pending = status.counts.pending,
                failed = status.counts.failed,
                "Files search"
            );
            (self.hooks.emit)(&status);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::process::tests::fake;
    use super::super::settings::{FilesSettings, IndexHours};
    use super::*;

    const HELPER_READY: &str = r#"{"ready": True, "dimension": 768, "vector_version": 1, "llama": "b11461", "media": True, "load_seconds": 0.1}"#;
    /// Every text and picture becomes the same direction: meaning cannot
    /// separate files here, so these tests exercise words and the worker.
    const HELPER_ANSWER: &str =
        r#"{"ok": True, "vectors": [[1.0] + [0.0] * 767 for _ in request.get("texts", [0])]}"#;

    fn service(
        dir: &Path,
        hold: Option<&'static str>,
    ) -> (Arc<FilesService>, Arc<Mutex<Vec<FilesState>>>) {
        service_at(dir, hold, 12 * 60, Power::default())
    }

    fn service_at(
        dir: &Path,
        hold: Option<&'static str>,
        minute: u16,
        power: Power,
    ) -> (Arc<FilesService>, Arc<Mutex<Vec<FilesState>>>) {
        let model_dir = model::dir(dir);
        std::fs::create_dir_all(&model_dir).unwrap();
        for file in model::ALL {
            std::fs::write(model_dir.join(file.name), b"stand-in").unwrap();
        }
        let programs = Programs {
            helper: Some(fake(dir, "helper", HELPER_READY, HELPER_ANSWER)),
            reader: None,
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let hooks = Hooks {
            path_allowed: Box::new(|_| true),
            hold: Box::new(move || hold.map(str::to_string)),
            minute: Box::new(move || minute),
            power: Box::new(move || power),
            emit: Box::new(move |status| log.lock().push(status.state)),
            source_changed: Box::new(|| {}),
        };
        if !FilesSettings::path(dir).exists() {
            FilesSettings::default().save(dir).unwrap();
        }
        (
            FilesService::start(dir.to_path_buf(), programs, hooks),
            seen,
        )
    }

    fn wait_for(service: &FilesService, state: FilesState) {
        let started = Instant::now();
        while service.status().state != state {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "stuck at {:?}",
                service.status()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn documents(dir: &Path) -> PathBuf {
        let folder = dir.join("Documents");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("invoice.md"),
            "Invoice K7Q2LM for the studio rent in March.",
        )
        .unwrap();
        std::fs::write(folder.join("notes.md"), "Planning notes for the offsite.").unwrap();
        folder
    }

    #[test]
    fn observed_path_join_uses_current_files_and_original_time_and_app() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        std::fs::write(folder.join("other.md"), "Invoice K7Q2LM unrelated.").unwrap();
        let (service, _) = service(dir.path(), None);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        let path = folder.join("invoice.md").canonicalize().unwrap();
        let app_data = dir.path().join("memory");
        std::fs::create_dir_all(&app_data).unwrap();
        let store = Arc::new(crate::storage::Store::new(&app_data).unwrap());
        let raw = serde_json::json!({"observed_targets":[{"version":1,"observation_id":"00000000-0000-4000-8000-000000000001","observed_at_ms":100,"acquisition":"ax_document","app_name":"Preview","target":{"kind":"file_path","value":path.to_string_lossy(),"policy_path":path.to_string_lossy()}}]}).to_string();
        let parent = crate::storage::MemoryRecord {
            id: "capture".into(),
            app_name: "Preview".into(),
            raw_evidence: raw,
            ..Default::default()
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            store
                .add_batch_preserving_ids(&[parent.clone()])
                .await
                .unwrap();
            store
                .index_observations_after_commit(&parent)
                .await
                .unwrap();
            let query = || service.search("K7Q2LM", None, 20, true).unwrap();
            assert!(query().hits.len() >= 2);
            let window = Some(crate::context_runtime::query_filters::TimeRange {
                start_ms: 100,
                end_ms: 101,
            });
            let join = |range, app, blocked| {
                crate::ipc::commands::files::join_observed_file_results(
                    &store,
                    Arc::clone(&service),
                    query(),
                    range,
                    app,
                    blocked,
                    20,
                    false,
                    Ok,
                )
            };
            let found = join(window, Some("Preview"), vec![]).await.unwrap();
            assert!(found.observation_coverage_incomplete);
            assert_eq!(found.hits.len(), 1);
            assert_eq!(Path::new(&found.hits[0].path).canonicalize().unwrap(), path);
            assert_eq!(found.hits[0].observed_path_at_ms, Some(100));
            let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let marker = Arc::clone(&completed);
            let writer_store = Arc::clone(&store);
            let parent_id = parent.id.clone();
            let search = query();
            let guarded = crate::ipc::commands::files::join_observed_file_results(
                &store,
                Arc::clone(&service),
                search,
                window,
                Some("Preview"),
                vec![],
                20,
                false,
                |result| {
                    tokio::spawn(async move {
                        writer_store.delete_memory_by_id(&parent_id).await.unwrap();
                        marker.store(true, Ordering::SeqCst);
                    });
                    std::thread::sleep(Duration::from_millis(100));
                    assert!(
                        !completed.load(Ordering::SeqCst),
                        "source writer entered before publication"
                    );
                    Ok(result)
                },
            )
            .await
            .unwrap();
            assert_eq!(guarded.hits.len(), 1);
            for _ in 0..50 {
                if completed.load(Ordering::SeqCst) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(completed.load(Ordering::SeqCst));
            store
                .add_batch_preserving_ids(&[parent.clone()])
                .await
                .unwrap();
            store
                .index_observations_after_commit(&parent)
                .await
                .unwrap();
            assert!(join(
                Some(crate::context_runtime::query_filters::TimeRange {
                    start_ms: 101,
                    end_ms: 102
                }),
                None,
                vec![]
            )
            .await
            .unwrap()
            .hits
            .is_empty());
            assert!(join(window, Some("Chrome"), vec![])
                .await
                .unwrap()
                .hits
                .is_empty());
            assert!(join(window, None, vec!["invoice.md".into()])
                .await
                .unwrap()
                .hits
                .is_empty());
            store.delete_memory_by_id(&parent.id).await.unwrap();
            assert!(join(window, None, vec![]).await.unwrap().hits.is_empty());
        });
        service.stop();
    }

    #[test]
    #[ignore = "requires pinned Files models, helpers, and frozen testbed"]
    fn real_helper_observed_join_preserves_frozen_file_ranks() {
        fn find(root: &Path, name: &str) -> Option<PathBuf> {
            for entry in std::fs::read_dir(root).ok()? {
                let path = entry.ok()?.path();
                if path.is_dir() {
                    if let Some(found) = find(&path, name) {
                        return Some(found);
                    }
                } else if path.file_name().is_some_and(|item| item == name) {
                    return path.canonicalize().ok();
                }
            }
            None
        }
        let root =
            PathBuf::from(std::env::var("FNDR_FILES_EVAL_ROOT").expect("FNDR_FILES_EVAL_ROOT"));
        let models =
            PathBuf::from(std::env::var("FNDR_FILES_EVAL_MODELS").expect("FNDR_FILES_EVAL_MODELS"));
        let fixture: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../evals/files/queries.json"
            ))
            .unwrap(),
        )
        .unwrap();
        let queries = fixture["queries"].as_array().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(model::dir(dir.path())).unwrap();
        for file in model::ALL {
            crate::models::verify_file_sha256(&models.join(file.name), file.sha256).unwrap();
            std::os::unix::fs::symlink(
                models.join(file.name),
                model::dir(dir.path()).join(file.name),
            )
            .unwrap();
        }
        let programs = Programs::locate();
        assert!(programs.helper.is_some() && programs.reader.is_some());
        let hooks = Hooks {
            path_allowed: Box::new(|_| true),
            hold: Box::new(|| None),
            minute: Box::new(|| 720),
            power: Box::new(Power::default),
            emit: Box::new(|_| {}),
            source_changed: Box::new(|| {}),
        };
        let service = FilesService::start(dir.path().to_path_buf(), programs, hooks);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![root.to_string_lossy().into()],
                index_on_battery: true,
                ..FilesSettings::default()
            })
            .unwrap();
        let started = Instant::now();
        loop {
            let status = service.status();
            if status.state == FilesState::Idle {
                assert_eq!(status.counts.failed, 0);
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(300),
                "index timed out: {:?}",
                status
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        let memory_dir = dir.path().join("memory");
        std::fs::create_dir_all(&memory_dir).unwrap();
        let store = crate::storage::Store::new(&memory_dir).unwrap();
        let mut records = Vec::new();
        let mut paths = std::collections::HashSet::new();
        for case in queries {
            let expected = case["expect"].as_str().unwrap();
            let path = find(&root, expected).unwrap_or_else(|| panic!("missing {expected}"));
            if !paths.insert(path.clone()) {
                continue;
            }
            let id = uuid::Uuid::new_v4().to_string();
            let raw = serde_json::json!({"observed_targets":[{"version":1,"observation_id":uuid::Uuid::new_v4().to_string(),"observed_at_ms":100,"acquisition":"ax_document","app_name":"Preview","target":{"kind":"file_path","value":path.to_string_lossy(),"policy_path":path.to_string_lossy()}}]}).to_string();
            records.push(crate::storage::MemoryRecord {
                id,
                app_name: "Preview".into(),
                raw_evidence: raw,
                ..Default::default()
            });
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            store.add_batch_preserving_ids(&records).await.unwrap();
            for parent in &records { store.index_observations_after_commit(parent).await.unwrap(); }
            let range = Some(crate::context_runtime::query_filters::TimeRange { start_ms: 100, end_ms: 101 });
            let mut baseline_at_1 = 0; let mut joined_at_1 = 0; let mut joined_at_5 = 0;
            for case in queries {
                let query = case["query"].as_str().unwrap(); let expected = case["expect"].as_str().unwrap();
                let before = service.search(query, None, 100, false).unwrap();
                let rank_before = before.hits.iter().position(|hit| Path::new(&hit.path).file_name().is_some_and(|name| name == expected));
                let after = crate::ipc::commands::files::join_observed_file_results(&store, Arc::clone(&service), before, range, Some("Preview"), vec![], 100, false, Ok).await.unwrap();
                let rank_after = after.hits.iter().position(|hit| Path::new(&hit.path).file_name().is_some_and(|name| name == expected));
                assert!(after.observation_coverage_incomplete);
                assert!(rank_after.zip(rank_before).is_none_or(|(a,b)| a <= b), "{query} rank regressed");
                baseline_at_1 += usize::from(rank_before == Some(0)); joined_at_1 += usize::from(rank_after == Some(0)); joined_at_5 += usize::from(rank_after.is_some_and(|r| r < 5));
                println!("{query}: baseline={rank_before:?} joined={rank_after:?}");
            }
            println!("baseline top1 {baseline_at_1}/{}; joined top1 {joined_at_1}/{} top5 {joined_at_5}/{}", queries.len(), queries.len(), queries.len());
            assert!(joined_at_1 >= baseline_at_1 && joined_at_1 * 100 >= queries.len() * 80 && joined_at_5 * 100 >= queries.len() * 95);
            let search = service.search(queries[0]["query"].as_str().unwrap(), None, 100, false).unwrap();
            let wrong = crate::ipc::commands::files::join_observed_file_results(&store, Arc::clone(&service), search, range, Some("WrongApp"), vec![], 100, false, Ok).await.unwrap();
            assert!(wrong.hits.is_empty());
            let search = service.search(queries[0]["query"].as_str().unwrap(), None, 100, false).unwrap();
            let wrong_time = Some(crate::context_runtime::query_filters::TimeRange { start_ms: 101, end_ms: 102 });
            let wrong = crate::ipc::commands::files::join_observed_file_results(&store, Arc::clone(&service), search, wrong_time, None, vec![], 100, false, Ok).await.unwrap();
            assert!(wrong.hits.is_empty());
        });
        service.stop();
    }

    #[test]
    fn file_watcher_notifies_source_change_before_reindex() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let model_dir = model::dir(dir.path());
        std::fs::create_dir_all(&model_dir).unwrap();
        for file in model::ALL {
            std::fs::write(model_dir.join(file.name), b"stand-in").unwrap();
        }
        let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = Arc::clone(&changes);
        let hooks = Hooks {
            path_allowed: Box::new(|_| true),
            hold: Box::new(|| None),
            minute: Box::new(|| 720),
            power: Box::new(Power::default),
            emit: Box::new(|_| {}),
            source_changed: Box::new(move || {
                observed.fetch_add(1, Ordering::SeqCst);
            }),
        };
        let programs = Programs {
            helper: Some(fake(dir.path(), "helper", HELPER_READY, HELPER_ANSWER)),
            reader: None,
        };
        let service = FilesService::start(dir.path().to_path_buf(), programs, hooks);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        let before = changes.load(Ordering::SeqCst);
        std::fs::write(folder.join("invoice.md"), "replacement content").unwrap();
        let start = Instant::now();
        while changes.load(Ordering::SeqCst) == before {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "watcher did not publish change"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        service.stop();
    }

    #[test]
    fn off_until_turned_on_then_indexes_and_searches() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        wait_for(&service, FilesState::Off);
        assert!(service
            .search("invoice", None, 10, false)
            .unwrap()
            .hits
            .is_empty());

        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        assert_eq!(service.status().counts.done, 2);

        let found = service.search("K7Q2LM", None, 10, false).unwrap();
        assert!(found.meaning, "the query went through the helper");
        assert!(found.hits[0].path.ends_with("invoice.md"));
        let found = service.search("file: invoi", None, 10, true).unwrap();
        assert!(!found.meaning, "words only never asks the model");
        assert!(
            found.hits[0].path.ends_with("invoice.md"),
            "the prefix narrows, the last word is a prefix"
        );

        // The stand-in embeds every text identically. Use words to observe
        // lifecycle changes without treating its unrelated semantic hits as files.
        // A new file is picked up by the watcher or the next look.
        std::fs::write(folder.join("lease.md"), "The lease allows one cat.").unwrap();
        service.poke(true);
        let started = Instant::now();
        while service
            .search("lease cat", None, 10, true)
            .unwrap()
            .hits
            .is_empty()
        {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "the new file never arrived"
            );
            std::thread::sleep(Duration::from_millis(100));
        }

        // A deleted file leaves on the watcher alone, after the quiet, not the next tick.
        std::fs::remove_file(folder.join("lease.md")).unwrap();
        let started = Instant::now();
        while !service
            .search("lease cat", None, 10, true)
            .unwrap()
            .hits
            .is_empty()
        {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the deleted file stayed in the index"
            );
            std::thread::sleep(Duration::from_millis(100));
        }

        // Visibility hides missing sources immediately; the watcher must also
        // remove the row, not leave a hidden tombstone in the store.
        let store = FilesStore::open(&service.index_file()).unwrap();
        while store
            .contains(&folder.join("lease.md").to_string_lossy())
            .unwrap()
        {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the deleted row stayed in the index"
            );
            std::thread::sleep(Duration::from_millis(100));
        }

        // Dropping the folder drops its files.
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        assert!(service
            .search("invoice", None, 10, false)
            .unwrap()
            .hits
            .is_empty());
        service.stop();
    }

    #[test]
    fn code_folders_are_searched_only_with_code() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("package.json"), "{}").unwrap();
        std::fs::write(
            repo.join("auth.ts"),
            "export function refreshAccessToken(user) {\n  return user;\n}\n",
        )
        .unwrap();
        let (service, _) = service(dir.path(), None);
        service
            .set_settings(FilesSettings {
                enabled: true,
                code_folders: vec![repo.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        let found = service
            .search("code: refreshAccessToken", None, 10, false)
            .unwrap();
        assert!(found.hits[0].path.ends_with("auth.ts"), "{found:?}");
        assert_eq!(found.hits[0].focus, Some(1.0));
        assert!(
            service
                .search("refreshAccessToken", None, 10, false)
                .unwrap()
                .hits
                .is_empty(),
            "code stays out of other searches"
        );
        assert!(service.is_indexed(&repo.join("auth.ts").to_string_lossy()));
        service.stop();
    }

    /// Uses the real JSON-line protocol. Only query embedding waits for a
    /// release byte; indexing still uses the fast synthetic vector fixture.
    fn block_query_helper(dir: &Path) -> std::os::unix::net::UnixListener {
        let socket = dir.join("query-helper.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let socket_path = serde_json::to_string(&socket.to_string_lossy()).unwrap();
        let answer = format!(
            "(lambda sock: (sock.connect({socket_path}), sock.sendall(b'1'), sock.recv(1), sock.close(), {HELPER_ANSWER})[-1])(__import__('socket').socket(__import__('socket').AF_UNIX, __import__('socket').SOCK_STREAM)) if request.get('texts', [''])[0].startswith('task:') else {HELPER_ANSWER}"
        );
        fake(dir, "helper", HELPER_READY, &answer);
        listener
    }

    fn accepted_query(
        listener: &std::os::unix::net::UnixListener,
    ) -> std::os::unix::net::UnixStream {
        use std::io::Read;

        let started = Instant::now();
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut accepted = [0];
                    stream.read_exact(&mut accepted).unwrap();
                    assert_eq!(accepted, [b'1']);
                    return stream;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        started.elapsed() < Duration::from_secs(5),
                        "query helper never accepted an embedding"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("query barrier failed: {error}"),
            }
        }
    }

    #[test]
    fn words_and_code_search_finish_while_query_embedding_is_blocked() {
        use std::io::Write;
        use std::sync::mpsc;

        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let repo = dir.path().join("app");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("package.json"), "{}").unwrap();
        std::fs::write(
            repo.join("auth.ts"),
            "export function refreshAccessToken(user) { return user; }\n",
        )
        .unwrap();
        let (service, _) = service(dir.path(), None);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into_owned()],
                code_folders: vec![repo.to_string_lossy().into_owned()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        let listener = block_query_helper(dir.path());
        let semantic_service = Arc::clone(&service);
        let semantic =
            std::thread::spawn(move || semantic_service.search("K7Q2LM", None, 10, false));
        let mut release = accepted_query(&listener);
        let (words_tx, words_rx) = mpsc::channel();
        let words_service = Arc::clone(&service);
        let words = std::thread::spawn(move || {
            let found = vec![
                words_service.search(
                    "file: invoi",
                    Some(HashSet::from([FileKind::Doc])),
                    10,
                    true,
                ),
                words_service.search("code: refreshAccessToken", None, 10, true),
                words_service.search("refreshAccessToken", None, 10, true),
            ];
            words_tx.send(found).unwrap();
        });
        let before_release = words_rx.recv_timeout(Duration::from_secs(2));
        // Release and join before asserting, so a regression cannot leave a
        // fake helper or blocked Rust search behind after a failed test.
        release.write_all(b"1").unwrap();
        let semantic = semantic.join().unwrap().unwrap();
        words.join().unwrap();
        let found = before_release.expect("words search waited for the model");
        assert!(semantic.meaning);
        let ordinary = found[0].as_ref().unwrap();
        assert!(!ordinary.meaning);
        assert!(ordinary.hits[0].path.ends_with("invoice.md"));
        assert!(found[1].as_ref().unwrap().hits[0].path.ends_with("auth.ts"));
        assert!(
            found[2].as_ref().unwrap().hits.is_empty(),
            "code leaked into ordinary files"
        );
        service.stop();
    }

    #[test]
    fn revocation_and_forget_during_embedding_cannot_reopen_the_index() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        let mut settings = FilesSettings {
            enabled: true,
            folders: vec![folder.to_string_lossy().into_owned()],
            ..FilesSettings::default()
        };
        service.set_settings(settings.clone()).unwrap();
        wait_for(&service, FilesState::Idle);
        let listener = block_query_helper(dir.path());
        let semantic_service = Arc::clone(&service);
        let semantic =
            std::thread::spawn(move || semantic_service.search("K7Q2LM", None, 10, false));
        let mut release = accepted_query(&listener);
        settings.enabled = false;
        service.set_settings(settings).unwrap();
        let forget_service = Arc::clone(&service);
        let forget = std::thread::spawn(move || forget_service.forget());
        let started = Instant::now();
        while service.index_file().exists() && started.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let removed_before_release = !service.index_file().exists();
        release.write_all(b"1").unwrap();
        let found = semantic.join().unwrap().unwrap();
        forget.join().unwrap().unwrap();
        assert!(
            removed_before_release,
            "forget held the index behind inference"
        );
        assert!(found.hits.is_empty());
        assert!(!found.meaning);
        assert!(
            !service.index_file().exists(),
            "the late query recreated a forgotten index"
        );
        assert!(!service.code_index_file().exists());
        assert!(service.query_side.lock().helper.is_none());
        service.stop();
    }

    #[test]
    fn a_hold_or_a_pause_keeps_files_queued() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), Some("FNDR is paused"));
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Held);
        let status = service.status();
        assert_eq!(
            (status.counts.pending, status.detail.as_deref()),
            (2, Some("FNDR is paused"))
        );
        service
            .set_settings(FilesSettings {
                enabled: true,
                paused: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Paused);
        service.stop();
    }

    #[test]
    fn pressure_hold_retries_and_rechecks_before_the_next_batch() {
        use crate::telemetry::system_metrics::{
            files_pressure_from_snapshot, HostMemorySnapshot, OsMemoryPressure,
            SystemMetricsSnapshot,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Documents");
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..5 {
            std::fs::write(
                folder.join(format!("note-{i}.md")),
                "A synthetic document for indexing.",
            )
            .unwrap();
        }
        let model_dir = model::dir(dir.path());
        std::fs::create_dir_all(&model_dir).unwrap();
        for file in model::ALL {
            std::fs::write(model_dir.join(file.name), b"stand-in").unwrap();
        }
        let phase = Arc::new(AtomicUsize::new(0));
        let state = Arc::clone(&phase);
        let hooks = Hooks {
            path_allowed: Box::new(|_| true),
            hold: Box::new(move || {
                let current = state
                    .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
                    .unwrap_or_else(|value| value);
                let level = match current {
                    1 | 3 => OsMemoryPressure::Normal,
                    _ => OsMemoryPressure::Warning,
                };
                let snapshot = SystemMetricsSnapshot {
                    generated_at_ms: 100_000,
                    host_memory: HostMemorySnapshot {
                        total_bytes: 1000,
                        available_bytes: 260,
                        pressure_label: "high".into(),
                        os_pressure: Some(level),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let (hold, reason) = files_pressure_from_snapshot(&snapshot, 100_000);
                hold.then(|| format!("waiting for memory ({reason})"))
            }),
            minute: Box::new(|| 12 * 60),
            power: Box::new(Power::default),
            emit: Box::new(|_| {}),
            source_changed: Box::new(|| {}),
        };
        let programs = Programs {
            helper: Some(fake(dir.path(), "helper", HELPER_READY, HELPER_ANSWER)),
            reader: None,
        };
        let service = FilesService::start(dir.path().to_path_buf(), programs, hooks);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Held);
        assert_eq!(service.status().counts.pending, 5);
        phase.store(1, Ordering::SeqCst);
        let started = Instant::now();
        loop {
            let status = service.status();
            if status.state == FilesState::Held && status.counts.pending == 1 {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "pressure did not stop the next batch: {status:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        phase.store(3, Ordering::SeqCst);
        wait_for(&service, FilesState::Idle);
        assert_eq!(service.status().counts.pending, 0);
        assert_eq!(service.status().counts.done, 5);
        service.stop();
    }

    #[test]
    fn a_passage_is_given_only_for_the_file_it_belongs_to() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        let hit = service.search("K7Q2LM", None, 10, false).unwrap().hits[0].clone();
        let text = service
            .passage(&hit.path, hit.segment_id, hit.provenance.as_ref())
            .unwrap();
        assert!(text.contains("K7Q2LM"), "{text}");
        assert_eq!(
            service.passage(
                "/elsewhere/invoice.md",
                hit.segment_id,
                hit.provenance.as_ref()
            ),
            None
        );
        service.stop();
    }

    #[test]
    fn reused_segment_id_never_resolves_a_stale_passage() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        let hit = service.search("K7Q2LM", None, 10, true).unwrap().hits[0].clone();
        let provenance = hit.provenance.as_ref().expect("indexed observation");
        assert!(service
            .passage(&hit.path, hit.segment_id, Some(provenance))
            .is_some());
        let store = FilesStore::open(&service.index_file()).unwrap();
        let file: i64 = store
            .db
            .query_row("SELECT id FROM files WHERE path = ?", [&hit.path], |row| {
                row.get(0)
            })
            .unwrap();
        store.clear_segments(file).unwrap();
        store
            .db
            .execute(
                "UPDATE files SET resource_uuid = ? WHERE id = ?",
                rusqlite::params![uuid::Uuid::new_v4().to_string(), file],
            )
            .unwrap();
        store.db.execute("INSERT INTO segments(id, file, kind, modality, loc) VALUES(?, ?, 'chunk', 'none', 1)", rusqlite::params![hit.segment_id, file]).unwrap();
        store
            .db
            .execute(
                "INSERT INTO fts(rowid, name, body) VALUES(?, '', 'unrelated replacement')",
                [hit.segment_id],
            )
            .unwrap();
        assert!(service
            .passage(&hit.path, hit.segment_id, Some(provenance))
            .is_none());
        assert!(service.passage(&hit.path, hit.segment_id, None).is_none());
        service.stop();
    }

    #[test]
    fn unknown_index_contract_and_wrong_helper_fall_back_to_words() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::Idle);
        let store = FilesStore::open(&service.index_file()).unwrap();
        store
            .db
            .execute("DELETE FROM meta WHERE key = 'vector_contract'", [])
            .unwrap();
        let found = service.search("K7Q2LM", None, 10, false).unwrap();
        assert_eq!(found.semantic_status, SemanticStatus::IndexContractUnknown);
        assert!(!found.meaning);
        assert!(found.hits[0].path.ends_with("invoice.md"));
        assert!(service.query_side.lock().helper.is_none());
        store.set_meta("vector_contract", VECTOR_CONTRACT).unwrap();
        fake(
            dir.path(),
            "helper",
            &HELPER_READY.replace("version\": 1", "version\": 2"),
            HELPER_ANSWER,
        );
        let found = service.search("K7Q2LM", None, 10, false).unwrap();
        assert_eq!(
            found.semantic_status,
            SemanticStatus::HelperContractMismatch
        );
        assert!(!found.meaning);
        assert!(found.hits[0].path.ends_with("invoice.md"));
        service.stop();
    }

    #[test]
    fn a_big_catch_up_waits_for_power_and_hours_and_says_until_when() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Notes");
        std::fs::create_dir_all(&folder).unwrap();
        for index in 0..(BIG_BACKLOG + 5) {
            std::fs::write(folder.join(format!("note-{index}.md")), "a note").unwrap();
        }
        let on_battery = Power {
            on_battery: true,
            ..Power::default()
        };
        let settings = FilesSettings {
            enabled: true,
            folders: vec![folder.to_string_lossy().into()],
            index_on_battery: false,
            ..FilesSettings::default()
        };
        let (service, _) = service_at(dir.path(), None, 12 * 60, on_battery);
        service.set_settings(settings.clone()).unwrap();
        wait_for(&service, FilesState::Held);
        assert_eq!(
            service.status().detail.as_deref(),
            Some("waiting for power: on battery")
        );
        service.stop();

        let night = FilesSettings {
            index_on_battery: true,
            hours: IndexHours::Between {
                start: 22 * 60,
                end: 7 * 60,
            },
            ..settings
        };
        let (service, _) = service_at(dir.path(), None, 12 * 60, on_battery);
        service.set_settings(night).unwrap();
        wait_for(&service, FilesState::WaitingForHours);
        assert_eq!(service.status().detail.as_deref(), Some("from 22:00"));
        service.stop();

        assert_eq!(
            Power {
                low_power_mode: true,
                ..Power::default()
            }
            .blocker(true),
            Some("waiting while Low Power Mode is on")
        );
        assert_eq!(
            on_battery.blocker(true),
            None,
            "on battery is fine by default"
        );
    }

    #[test]
    fn without_the_model_it_asks_for_it_and_searches_words_only() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        std::fs::remove_file(model::dir(dir.path()).join(model::MEDIA.name)).unwrap();
        service
            .set_settings(FilesSettings {
                enabled: true,
                folders: vec![folder.to_string_lossy().into()],
                ..FilesSettings::default()
            })
            .unwrap();
        wait_for(&service, FilesState::NeedsModel);
        service.stop();
    }

    #[test]
    fn cached_results_and_passages_require_current_consent_and_source() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        let mut settings = FilesSettings {
            enabled: true,
            folders: vec![folder.to_string_lossy().into_owned()],
            ..FilesSettings::default()
        };
        service.set_settings(settings.clone()).unwrap();
        wait_for(&service, FilesState::Idle);
        let hit = service.search("K7Q2LM", None, 10, true).unwrap().hits[0].clone();
        assert!(service.is_indexed(&hit.path));
        settings.enabled = false;
        service.set_settings(settings.clone()).unwrap();
        assert!(!service.is_indexed(&hit.path));
        assert!(service
            .passage(&hit.path, hit.segment_id, hit.provenance.as_ref())
            .is_none());
        settings.enabled = true;
        settings.paused = true;
        settings.excluded_types = "md".into();
        service.set_settings(settings.clone()).unwrap();
        assert!(service
            .search("K7Q2LM", None, 10, true)
            .unwrap()
            .hits
            .is_empty());
        assert!(!service.is_indexed(&hit.path));
        settings.excluded_types.clear();
        service.set_settings(settings).unwrap();
        std::fs::remove_file(&hit.path).unwrap();
        assert!(!service.is_indexed(&hit.path));
        assert!(service
            .passage(&hit.path, hit.segment_id, hit.provenance.as_ref())
            .is_none());
        service.stop();
    }

    #[test]
    fn sync_preserves_an_unavailable_selected_root_but_not_a_removed_root() {
        let dir = tempfile::tempdir().unwrap();
        let folder = documents(dir.path());
        let (service, _) = service(dir.path(), None);
        let store = FilesStore::open_in_memory().unwrap();
        let options = super::super::IndexOptions::default();
        service
            .sync(&store, std::slice::from_ref(&folder), &options, dir.path())
            .unwrap();
        let path = folder.join("invoice.md").to_string_lossy().into_owned();
        assert!(store.contains(&path).unwrap());
        std::fs::rename(&folder, dir.path().join("Disconnected")).unwrap();
        service
            .sync(&store, std::slice::from_ref(&folder), &options, dir.path())
            .unwrap();
        assert!(store.contains(&path).unwrap());
        service.sync(&store, &[], &options, dir.path()).unwrap();
        assert!(!store.contains(&path).unwrap());
        service.stop();
    }
}
