//! Files search (ADR 039): settings, status, search, and acting on a found
//! file. The service is one per app; `start` runs at launch. Open, reveal,
//! copy and preview act only on files in the Files index, so a script in a
//! window cannot point them at anything else.

use crate::files::model;
use crate::files::reader::FilesReader;
use crate::files::service::{FilesSearch, FilesService, FilesStatus, Hooks, Power, Programs};
use crate::files::settings::FilesSettings;
use crate::files::FileKind;
use crate::AppState;
use chrono::Timelike;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter, State};

static SERVICE: OnceLock<Arc<FilesService>> = OnceLock::new();
static MODEL_BUSY: AtomicBool = AtomicBool::new(false);
static SETTINGS_WRITER: OnceLock<Arc<tokio::sync::Mutex<()>>> = OnceLock::new();
static OBSERVATION_PATH_CHECKS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

/// Download, import and deletion must not mutate the same model files together.
struct ModelOperation;

impl ModelOperation {
    fn begin() -> Result<Self, String> {
        MODEL_BUSY
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| Self)
            .map_err(|_| {
                "A Files model operation is already running. Try again when it finishes.".into()
            })
    }
}

impl Drop for ModelOperation {
    fn drop(&mut self) {
        MODEL_BUSY.store(false, Ordering::SeqCst);
    }
}

fn model_consent(service: &FilesService) -> bool {
    let settings = service.settings();
    settings.enabled && (!settings.folders.is_empty() || !settings.code_folders.is_empty())
}

/// Starts Files search's worker with the live app blocklist.
pub fn start(app: AppHandle, state: Arc<AppState>) {
    let rebuild_store = Arc::clone(&state.store);
    let emitter = app.clone();
    let change_emitter = app.clone();
    let privacy_state = Arc::clone(&state);
    let hooks = Hooks {
        path_allowed: Box::new(move |path| {
            let config = privacy_state.config.read();
            path_allowed(path, &config.blocklist)
        }),
        hold: Box::new(move || {
            let (skip, reason) =
                crate::telemetry::system_metrics::pressure_recommends_skipping_heavy_models();
            if skip {
                return Some(format!("waiting for memory ({reason})"));
            }
            // Qwen holds this while it reads a capture: the GPU is busy, so wait.
            if state.model_pipeline_lock.try_lock().is_err() {
                return Some("waiting for FNDR's own model".into());
            }
            None
        }),
        minute: Box::new(|| {
            let now = chrono::Local::now();
            (now.hour() * 60 + now.minute()) as u16
        }),
        power: Box::new(mac_power),
        emit: Box::new(move |status: &FilesStatus| {
            let _ = emitter.emit("files://status", status);
        }),
        source_changed: Box::new(move || {
            let _ = change_emitter.emit("files://source-changed", ());
        }),
    };
    let app_data_dir = match crate::config::fndr_app_data_dir(tauri::Manager::path(&app)) {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!("Files search did not start: {error}");
            return;
        }
    };
    let files = FilesService::start(app_data_dir, Programs::locate(), hooks);
    let _ = SERVICE.set(Arc::clone(&files));
    tauri::async_runtime::spawn(async move {
        let mut offset = 0;
        let mut pages_in_burst = 0;
        loop {
            if files.is_stopped() {
                break;
            }
            if !files.settings().enabled || files.settings().paused {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
            match rebuild_store.rebuild_observation_page(offset, 64).await {
                Ok(64) => {
                    offset += 64;
                    pages_in_burst += 1;
                    let delay = if pages_in_burst >= 12 {
                        pages_in_burst = 0;
                        std::time::Duration::from_secs(60)
                    } else {
                        std::time::Duration::from_secs(5)
                    };
                    for _ in 0..delay.as_secs() {
                        if files.is_stopped() {
                            return;
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    }
                }
                Ok(_) => break,
                Err(error) => {
                    tracing::warn!(%error, "observation rebuild incomplete");
                    break;
                }
            }
        }
    });
}

fn path_allowed(path: &Path, blocklist: &[String]) -> bool {
    use crate::privacy::Blocklist;
    if Blocklist::is_context_blocked(None, Some(&path.to_string_lossy()), blocklist) {
        return false;
    }
    path.canonicalize().is_ok_and(|resolved| {
        !Blocklist::is_context_blocked(None, Some(&resolved.to_string_lossy()), blocklist)
    })
}

/// Low Power Mode and the thermal state from Foundation; the power source
/// from `pmset`, as `system_resources` reads it. A Mac with no battery is on AC.
#[cfg(target_os = "macos")]
fn mac_power() -> Power {
    use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState};
    #[allow(unused_unsafe)]
    let (low_power_mode, thermal) = unsafe {
        let info = NSProcessInfo::processInfo();
        (info.isLowPowerModeEnabled(), info.thermalState())
    };
    let on_battery = std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains("'Battery Power'"))
        .unwrap_or(false);
    Power {
        low_power_mode,
        warm: thermal == NSProcessInfoThermalState::Serious
            || thermal == NSProcessInfoThermalState::Critical,
        on_battery,
    }
}

#[cfg(not(target_os = "macos"))]
fn mac_power() -> Power {
    Power::default()
}

fn service() -> Result<&'static Arc<FilesService>, String> {
    SERVICE
        .get()
        .ok_or_else(|| "Files search is not running".to_string())
}

fn indexed(path: &str) -> Result<PathBuf, String> {
    if service()?.is_indexed(path) {
        Ok(PathBuf::from(path))
    } else {
        Err("That file is not in Files search.".into())
    }
}

fn reader() -> Result<FilesReader, String> {
    let program = service()?
        .programs()
        .reader
        .clone()
        .ok_or("The Files reader is not installed.")?;
    FilesReader::start(&program)
}

#[tauri::command]
pub async fn files_status() -> Result<FilesStatus, String> {
    Ok(service()?.status())
}

#[tauri::command]
pub async fn files_settings_get() -> Result<FilesSettings, String> {
    Ok(service()?.settings())
}

#[tauri::command]
pub async fn files_settings_set(
    state: State<'_, Arc<AppState>>,
    settings: FilesSettings,
) -> Result<FilesStatus, String> {
    let writer = Arc::clone(SETTINGS_WRITER.get_or_init(|| Arc::new(tokio::sync::Mutex::new(()))))
        .lock_owned()
        .await;
    let state = Arc::clone(state.inner());
    let service = service()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _writer = writer;
        let old = service.settings();
        let affects_access = old.enabled != settings.enabled
            || old.folders != settings.folders
            || old.code_folders != settings.code_folders
            || old.excluded_folders != settings.excluded_folders
            || old.excluded_types != settings.excluded_types
            || old.include_datasets != settings.include_datasets;
        let mutation = affects_access.then(|| state.begin_privacy_mutation());
        let result = service.set_settings(settings);
        if let Some(mutation) = mutation {
            mutation.finish();
        }
        result?;
        Ok(service.status())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Files have no verified capture-time/app association yet. A plain filename,
/// quoted exact query or code search keeps its literal meaning.
fn requires_observation_filter(
    query: &str,
    apps: &[String],
    now: chrono::DateTime<chrono::Local>,
) -> bool {
    let parsed = crate::context_runtime::query_filters::parse_query_filters(query, now, apps);
    parsed.time.is_some() || parsed.app.is_some()
}

fn observation_content_query(query: &str) -> String {
    let pattern = regex::Regex::new(r#"\"[^\"]*\"|\S+"#).expect("query tokens");
    let words = pattern
        .find_iter(query)
        .map(|m| m.as_str())
        .collect::<Vec<_>>();
    let mut out = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let is_intent = |word: &str| {
            ["read", "saw", "viewed", "opened"]
                .iter()
                .any(|verb| word.eq_ignore_ascii_case(verb))
        };
        if words[index].eq_ignore_ascii_case("i")
            && words.get(index + 1).is_some_and(|word| is_intent(word))
        {
            index += 2;
            if words
                .get(index)
                .is_some_and(|word| word.eq_ignore_ascii_case("about"))
            {
                index += 1;
            }
            continue;
        }
        out.push(words[index]);
        index += 1;
    }
    out.join(" ")
}

/// Files matching `query`. `kinds` narrows to some kinds (`pdf`, `image`, ...).
/// `words_only` answers at once while typing; the full search follows on a pause.
#[tauri::command]
pub async fn files_search(
    state: State<'_, Arc<AppState>>,
    query: String,
    kinds: Option<Vec<String>>,
    limit: Option<usize>,
    words_only: Option<bool>,
    observation_context: Option<String>,
    time_filter: Option<String>,
    app_filter: Option<String>,
) -> Result<FilesSearch, String> {
    let service = service()?;
    let stamp = state.privacy_policy.snapshot()?;
    let apps = crate::ipc::commands::stats::cached_app_names(state.inner())
        .await
        .unwrap_or_default();
    let parsed = crate::context_runtime::query_filters::parse_query_filters(
        observation_context.as_deref().unwrap_or(&query),
        chrono::Local::now(),
        &apps,
    );
    let now_ms = chrono::Utc::now().timestamp_millis();
    let explicit_time = match time_filter.as_deref() {
        None => None,
        Some("1h") => Some(3_600_000),
        Some("24h") => Some(86_400_000),
        Some("7d") => Some(604_800_000),
        Some(_) => return Err("Unsupported observation time filter".into()),
    };
    let explicit_range =
        explicit_time.map(
            |duration| crate::context_runtime::query_filters::TimeRange {
                start_ms: now_ms - duration,
                end_ms: i64::MAX,
            },
        );
    let range = match (parsed.time, explicit_range) {
        (Some(a), Some(b)) => Some(crate::context_runtime::query_filters::TimeRange {
            start_ms: a.start_ms.max(b.start_ms),
            end_ms: a.end_ms.min(b.end_ms),
        }),
        (a, b) => a.or(b),
    };
    let incompatible_app = matches!((&parsed.app, &app_filter), (Some(a), Some(b)) if a != b);
    let app = app_filter.as_deref().or(parsed.app.as_deref());
    let observed = range.is_some() || app.is_some();
    let mut kinds: Option<HashSet<FileKind>> = kinds.map(|kinds| {
        kinds
            .iter()
            .filter_map(|kind| FileKind::parse(kind))
            .collect()
    });
    if observed
        && regex::Regex::new(r#"\"[^\"]*\"|\S+"#)
            .expect("query tokens")
            .find_iter(&parsed.text)
            .any(|token| {
                token.as_str().eq_ignore_ascii_case("pdf")
                    || token.as_str().eq_ignore_ascii_case("pdfs")
            })
    {
        let pdf = HashSet::from([FileKind::Pdf]);
        kinds = Some(
            kinds
                .map(|selected| selected.intersection(&pdf).copied().collect())
                .unwrap_or(pdf),
        );
    }
    let limit = limit.unwrap_or(20).clamp(1, 100);
    let words_only = words_only.unwrap_or(false);
    let search_query = if observed {
        let content = if parsed.time.is_some() || parsed.app.is_some() {
            observation_content_query(&parsed.text)
        } else {
            parsed.text.clone()
        };
        if query.trim_start().starts_with("code:") {
            format!("code: {content}")
        } else {
            content
        }
    } else {
        query
    };
    let search_service = Arc::clone(&service);
    let mut result = tauri::async_runtime::spawn_blocking(move || {
        search_service.search(
            &search_query,
            kinds,
            if observed { 100 } else { limit },
            words_only,
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    if observed {
        let blocklist = state.config.read().blocklist.clone();
        return join_observed_file_results(
            &state.store,
            Arc::clone(service),
            result,
            range,
            app,
            blocklist,
            limit,
            incompatible_app,
            |mut result| {
                state.privacy_policy.publish_if_current(&stamp, || {
                    result.policy_stamp = Some(stamp.clone());
                    result
                })
            },
        )
        .await;
    }
    state.privacy_policy.publish_if_current(&stamp, || {
        result.policy_stamp = Some(stamp.clone());
        result
    })
}

pub(crate) async fn join_observed_file_results(
    store: &crate::storage::Store,
    service: Arc<FilesService>,
    mut result: FilesSearch,
    range: Option<crate::context_runtime::query_filters::TimeRange>,
    app: Option<&str>,
    blocklist: Vec<String>,
    limit: usize,
    incompatible_app: bool,
    publish: impl FnOnce(FilesSearch) -> Result<FilesSearch, String>,
) -> Result<FilesSearch, String> {
    {
        let validation_service = Arc::clone(&service);
        let checked_blocklist = blocklist.clone();
        let permit = Arc::clone(
            OBSERVATION_PATH_CHECKS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(2))),
        )
        .try_acquire_owned()
        .map_err(|_| "File observation checks are busy. Try again.".to_string())?;
        let checked = tauri::async_runtime::spawn_blocking(move || {
            let _permit = permit;
            result
                .hits
                .into_iter()
                .enumerate()
                .filter_map(|(index, hit)| {
                    let current = Path::new(&hit.path).canonicalize().ok()?;
                    (path_allowed(&current, &checked_blocklist)
                        && validation_service.is_indexed(&hit.path))
                    .then_some((index, hit, current))
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|error| error.to_string())?;
        let _source_guard = store.source_projection_guard().await;
        let range = range.unwrap_or(crate::context_runtime::query_filters::TimeRange {
            start_ms: i64::MIN,
            end_ms: i64::MAX,
        });
        let observations = store
            .resolve_observed_targets(range.start_ms, range.end_ms, app, 120, &blocklist)
            .await
            .map(|(rows, _)| rows)
            .unwrap_or_default();
        let observations = if incompatible_app {
            Vec::new()
        } else {
            observations
        };
        let mut strong = 0;
        let mut hits = Vec::new();
        for (index, mut hit, current) in checked {
            let observed_at = observations
                .iter()
                .filter(|row| row.observation.target.kind == "file_path")
                .filter(|row| {
                    row.observation
                        .target
                        .policy_path
                        .as_deref()
                        .is_some_and(|path| Path::new(path) == current)
                })
                .map(|row| row.observation.observed_at_ms)
                .max();
            if let Some(observed_at) = observed_at {
                hit.observed_path_at_ms = Some(observed_at);
                if index < result.strong {
                    strong += 1;
                }
                hits.push(hit);
                if hits.len() == limit {
                    break;
                }
            }
        }
        result.hits = hits;
        result.strong = strong;
        result.observation_coverage_incomplete = true;
        publish(result)
    }
}

/// Downloads EmbeddingGemma 2 (865 MB, once), with `files://download` progress events.
#[tauri::command]
pub async fn files_model_download(app: AppHandle) -> Result<(), String> {
    let service = service()?;
    if !model_consent(service) {
        return Err("Enable Files search and choose folders before downloading its model.".into());
    }
    let operation = ModelOperation::begin()?;
    let dir = model::dir(service.app_data_dir());
    tauri::async_runtime::spawn(async move {
        let _operation = operation;
        let total = model::total_bytes();
        let mut done_before: u64 = model::ALL
            .iter()
            .filter(|file| dir.join(file.name).is_file())
            .map(|file| file.bytes)
            .sum();
        let mut last_file = "";
        let progress_app = app.clone();
        let result = model::download(&dir, |progress| {
            if progress.file != last_file {
                if !last_file.is_empty() {
                    done_before += model::ALL.iter().find(|file| file.name == last_file).map_or(0, |file| file.bytes);
                }
                last_file = progress.file;
            }
            let _ = progress_app.emit(
                "files://download",
                serde_json::json!({ "bytes": done_before + progress.bytes, "total": total, "done": false }),
            );
        }, || model_consent(service))
        .await;
        let error = result.err();
        service.models_changed();
        drop(_operation);
        let _ = app.emit(
            "files://download",
            serde_json::json!({ "done": true, "error": error, "total": total }),
        );
    });
    Ok(())
}

/// Opens a found file in its app, at its page or moment.
#[tauri::command]
pub async fn files_open(
    path: String,
    page: Option<usize>,
    seconds: Option<f64>,
    words: Option<Vec<String>>,
) -> Result<String, String> {
    let path = indexed(&path)?;
    tauri::async_runtime::spawn_blocking(move || {
        let path = indexed(&path.to_string_lossy())?;
        reader()?.open(&path, page, seconds, &words.unwrap_or_default())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Opens code at its line in the editor chosen in Settings.
#[tauri::command]
pub async fn files_open_code(path: String, line: usize) -> Result<String, String> {
    let path = indexed(&path)?;
    let editor = service()?.settings().code_editor;
    tauri::async_runtime::spawn_blocking(move || {
        let path = indexed(&path.to_string_lossy())?;
        reader()?.open_code(&path, line.max(1), editor.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The code editors installed here, for Settings.
#[tauri::command]
pub async fn files_editors() -> Result<Vec<crate::files::reader::Editor>, String> {
    tauri::async_runtime::spawn_blocking(|| reader()?.editors())
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn files_reveal(path: String) -> Result<(), String> {
    let path = indexed(&path)?;
    std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(&path)
        .status()
        .map_err(|error| error.to_string())
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err("Finder could not show it.".into())
            }
        })
}

#[tauri::command]
pub async fn files_copy(path: String) -> Result<(), String> {
    let path = indexed(&path)?;
    tauri::async_runtime::spawn_blocking(move || {
        let path = indexed(&path.to_string_lossy())?;
        reader()?.copy(&path)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Thumbnails Quick Look draws, as data URLs by path, from one reader and a
/// small cache. A file it can't draw is left out; the row shows its kind.
#[tauri::command]
pub async fn files_thumbnails(
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
    pixels: Option<u32>,
) -> Result<FilesStamped<std::collections::HashMap<String, String>>, String> {
    let stamp = state.privacy_policy.snapshot()?;
    use base64::Engine;
    use std::collections::HashMap;
    use std::sync::Mutex;
    // Keyed by the file's modification time too, so an edited picture is drawn again.
    static CACHE: OnceLock<
        Mutex<HashMap<(PathBuf, u32, Option<std::time::SystemTime>, String, u64), String>>,
    > = OnceLock::new();
    const KEEP: usize = 400;
    let pixels = pixels.unwrap_or(144).clamp(32, 512);

    let paths: Vec<PathBuf> = paths
        .iter()
        .take(48)
        .filter_map(|path| indexed(path).ok())
        .collect();
    let cache_stamp = stamp.clone();
    let value = tauri::async_runtime::spawn_blocking(
        move || -> Result<std::collections::HashMap<String, String>, String> {
            let cache = CACHE.get_or_init(Default::default);
            let mut found = HashMap::new();
            let mut missing = Vec::new();
            {
                let cache = cache.lock().map_err(|_| "thumbnail cache poisoned")?;
                for path in paths {
                    if indexed(&path.to_string_lossy()).is_err() {
                        continue;
                    }
                    let modified = std::fs::metadata(&path)
                        .and_then(|meta| meta.modified())
                        .ok();
                    match cache.get(&(
                        path.clone(),
                        pixels,
                        modified,
                        cache_stamp.session.clone(),
                        cache_stamp.generation,
                    )) {
                        Some(url) => {
                            found.insert(path.to_string_lossy().into_owned(), url.clone());
                        }
                        None => missing.push((path, modified)),
                    }
                }
            }
            if missing.is_empty() {
                return Ok(found);
            }
            let mut reader = reader()?;
            let mut drawn = Vec::new();
            for (path, modified) in missing {
                if indexed(&path.to_string_lossy()).is_err() {
                    continue;
                }
                if let Ok(png) = reader.thumbnail(&path, pixels) {
                    if indexed(&path.to_string_lossy()).is_err() {
                        continue;
                    }
                    let url = format!(
                        "data:image/png;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(png)
                    );
                    found.insert(path.to_string_lossy().into_owned(), url.clone());
                    drawn.push((
                        (
                            path,
                            pixels,
                            modified,
                            cache_stamp.session.clone(),
                            cache_stamp.generation,
                        ),
                        url,
                    ));
                }
            }
            let mut cache = cache.lock().map_err(|_| "thumbnail cache poisoned")?;
            if cache.len() + drawn.len() > KEEP {
                cache.clear();
            }
            cache.extend(drawn);
            found.retain(|path, _| indexed(path).is_ok());
            Ok(found)
        },
    )
    .await
    .map_err(|error| error.to_string())??;
    state
        .privacy_policy
        .publish_if_current(&stamp, || FilesStamped {
            value,
            policy_stamp: stamp.clone(),
        })
}

/// Quick Find hands its search to Search and Ask: Quick Find hides, the main
/// window comes forward and gets `files://open-search`.
#[tauri::command]
pub async fn files_open_in_window(
    app: AppHandle,
    query: String,
    kinds: Option<Vec<String>>,
) -> Result<(), String> {
    use tauri::Manager;
    if let Some(omnibar) = app.get_webview_window(super::omnibar::OMNIBAR_LABEL) {
        let _ = omnibar.hide();
    }
    let main = app
        .get_webview_window("main")
        .ok_or("FNDR's window is not open.")?;
    let _ = main.show();
    let _ = main.set_focus();
    app.emit_to(
        "main",
        "files://open-search",
        serde_json::json!({ "query": query, "kinds": kinds }),
    )
    .map_err(|error| error.to_string())
}

/// Quick Look for a found file. `path` toggles it for that file; with
/// `follow` it shows that file whatever showed before (the selection moved);
/// no path closes it. Returns whether Quick Look shows now, so a window the
/// person closed themselves never leaves the surface thinking it is open.
#[tauri::command]
pub async fn files_quick_look(path: Option<String>, follow: Option<bool>) -> Result<bool, String> {
    use std::sync::Mutex;
    static SHOWING: Mutex<Option<(PathBuf, std::process::Child)>> = Mutex::new(None);
    let path = path.map(|path| indexed(&path)).transpose()?;
    let mut showing = SHOWING.lock().map_err(|_| "Quick Look state poisoned")?;
    let mut shown = None;
    if let Some((was, mut child)) = showing.take() {
        let alive = matches!(child.try_wait(), Ok(None));
        if alive && path.as_ref() == Some(&was) && follow.unwrap_or(false) {
            *showing = Some((was, child));
            return Ok(true);
        }
        if alive {
            let _ = child.kill();
        }
        let _ = child.wait();
        if alive {
            shown = Some(was);
        }
    }
    let Some(path) = path else {
        return Ok(false);
    };
    if shown.as_ref() == Some(&path) && !follow.unwrap_or(false) {
        return Ok(false);
    }
    let child = std::process::Command::new("/usr/bin/qlmanage")
        .arg("-p")
        .arg(&path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("Quick Look did not start: {error}"))?;
    *showing = Some((path, child));
    Ok(true)
}

fn with_preview_scratch<T>(
    root: &Path,
    operation: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    let scratch = tempfile::Builder::new()
        .prefix("preview-")
        .tempdir_in(root)
        .map_err(|error| error.to_string())?;
    operation(scratch.path())
}

/// A preview as a data URL: the picture, or the matched page or frame.
#[tauri::command]
pub async fn files_preview(
    state: State<'_, Arc<AppState>>,
    path: String,
    kind: String,
    page: Option<usize>,
    seconds: Option<f64>,
) -> Result<FilesStamped<String>, String> {
    use base64::Engine;
    let stamp = state.privacy_policy.snapshot()?;
    let path = indexed(&path)?;
    let scratch_root = service()?.app_data_dir().join("files").join("previews");
    let value = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let path = indexed(&path.to_string_lossy())?;
        with_preview_scratch(&scratch_root, |scratch| {
            let mut reader = reader()?;
            let image: PathBuf = match kind.as_str() {
                "pdf" => reader.preview(&path, Some(page.unwrap_or(1)), None, scratch)?,
                "video" => reader.preview(&path, None, Some(seconds.unwrap_or(0.0)), scratch)?,
                "image" | "screenshot" => {
                    use crate::files::reader::Reader;
                    reader
                        .picture(&path, false, 1, scratch)?
                        .path
                        .ok_or("This picture cannot be shown.")?
                }
                _ => return Err("No picture preview for this kind.".into()),
            };
            let bytes = std::fs::read(&image).map_err(|error| error.to_string())?;
            indexed(&path.to_string_lossy())?;
            let mime = if image.extension().and_then(|ext| ext.to_str()) == Some("png") {
                "image/png"
            } else {
                "image/jpeg"
            };
            Ok(format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ))
        })
    })
    .await
    .map_err(|error| error.to_string())??;
    state
        .privacy_policy
        .publish_if_current(&stamp, || FilesStamped {
            value,
            policy_stamp: stamp.clone(),
        })
}

/// Turns Files search off and deletes its index. The model files stay unless `model` is true.
#[tauri::command]
pub async fn files_forget(
    state: State<'_, Arc<AppState>>,
    model: bool,
) -> Result<FilesStatus, String> {
    let writer = Arc::clone(SETTINGS_WRITER.get_or_init(|| Arc::new(tokio::sync::Mutex::new(()))))
        .lock_owned()
        .await;
    let state = Arc::clone(state.inner());
    let service = service()?;
    let operation = if model {
        Some(ModelOperation::begin()?)
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _writer = writer;
        let _operation = operation;
        let mutation = state.begin_privacy_mutation();
        let result = (|| {
            let mut settings = service.settings();
            settings.enabled = false;
            service.set_settings(settings)?;
            service.forget()?;
            if model {
                let dir = crate::files::model::dir(service.app_data_dir());
                if dir.exists() {
                    std::fs::remove_dir_all(&dir).map_err(|error| error.to_string())?;
                }
            }
            service.models_changed();
            Ok(service.status())
        })();
        mutation.finish();
        result
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The usual folders that exist here, for setup to offer: Documents, Desktop,
/// Downloads, Pictures, Movies and Music.
#[tauri::command]
pub async fn files_suggested_folders() -> Result<Vec<String>, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("No home folder")?;
    Ok([
        "Documents",
        "Desktop",
        "Downloads",
        "Pictures",
        "Movies",
        "Music",
    ]
    .iter()
    .map(|name| home.join(name))
    .filter(|folder| folder.is_dir())
    .map(|folder| folder.to_string_lossy().to_string())
    .collect())
}

/// A folder the person picks, or nothing when they cancel.
#[tauri::command]
pub async fn files_pick_folder() -> Result<Option<String>, String> {
    let folder = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Choose a folder for Files search")
            .pick_folder()
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(folder.map(|folder| folder.to_string_lossy().to_string()))
}

/// How many files a folder holds of each kind, by metadata only: setup shows
/// what a first pass involves before anything is read.
#[tauri::command]
pub async fn files_estimate(
    folders: Vec<String>,
) -> Result<crate::files::estimate::Estimate, String> {
    let settings = service()?.settings();
    tauri::async_runtime::spawn_blocking(move || {
        let roots: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Ok(crate::files::estimate::estimate(
            &roots,
            &settings.index_options(),
            Path::new(&home),
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The chosen folders as Settings shows them: can each be read, and how far along it is.
#[tauri::command]
pub async fn files_folders() -> Result<Vec<crate::files::service::FolderInfo>, String> {
    let service = service()?;
    tauri::async_runtime::spawn_blocking(move || service.folders())
        .await
        .map_err(|error| error.to_string())
}

/// The folders one level inside a chosen folder, to tick off one by one.
#[tauri::command]
pub async fn files_subfolders(folder: String) -> Result<Vec<String>, String> {
    let settings = service()?.settings();
    if !settings.folders.contains(&folder) {
        return Err("That folder is not in Files search.".into());
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("No home folder")?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::files::folders::subfolders(Path::new(&folder), &home)
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    })
    .await
    .map_err(|error| error.to_string())
}

/// Folders that hold code, for code search to offer before the person picks their own.
#[tauri::command]
pub async fn files_suggested_code_folders(searched: Vec<String>) -> Result<Vec<String>, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("No home folder")?;
    let searched: Vec<PathBuf> = searched.iter().map(PathBuf::from).collect();
    tauri::async_runtime::spawn_blocking(move || {
        crate::files::folders::code_candidates(&home, &searched)
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    })
    .await
    .map_err(|error| error.to_string())
}

/// The model's two download links, for a network that blocks the download here.
#[tauri::command]
pub async fn files_model_links() -> Result<Vec<String>, String> {
    Ok(model::ALL.iter().map(|file| file.url()).collect())
}

/// The model files the person downloaded elsewhere: they pick them, each is
/// checked against the pinned size and SHA-256, then copied in place.
#[tauri::command]
pub async fn files_model_import() -> Result<Vec<String>, String> {
    let service = service()?;
    if !model_consent(service) {
        return Err("Enable Files search and choose folders before importing its model.".into());
    }
    let operation = ModelOperation::begin()?;
    let dir = model::dir(service.app_data_dir());
    let taken = tauri::async_runtime::spawn_blocking(move || {
        let _operation = operation;
        let Some(paths) = rfd::FileDialog::new()
            .set_title("Choose the two EmbeddingGemma 2 files")
            .add_filter("GGUF", &["gguf"])
            .pick_files()
        else {
            return Ok(Vec::new());
        };
        if !model_consent(service) {
            return Err("Files search was turned off before the import.".into());
        }
        model::import(&dir, &paths)
    })
    .await
    .map_err(|error| error.to_string())??;
    if !taken.is_empty() {
        service.models_changed();
    }
    Ok(taken.into_iter().map(str::to_string).collect())
}

/// System Settings at Full Disk Access, for a folder macOS keeps FNDR out of.
#[tauri::command]
pub async fn files_open_privacy_settings() -> Result<(), String> {
    std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        .status()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The text a hit matched in, for the preview: a page, a stretch of a document, lines of code.
#[derive(serde::Serialize)]
pub struct FilesStamped<T> {
    pub value: T,
    pub policy_stamp: crate::privacy::policy::PolicyStamp,
}

#[derive(serde::Serialize)]
pub struct FilesPassage {
    pub text: Option<String>,
    pub policy_stamp: crate::privacy::policy::PolicyStamp,
}

#[tauri::command]
pub async fn files_passage(
    state: State<'_, Arc<AppState>>,
    path: String,
    segment_id: i64,
    provenance: Option<crate::storage::schema::EvidenceProvenance>,
) -> Result<FilesPassage, String> {
    let stamp = state.privacy_policy.snapshot()?;
    let service = service()?;
    let text = tauri::async_runtime::spawn_blocking(move || {
        service
            .passage(&path, segment_id, provenance.as_ref())
            .map(|text| {
                const MOST: usize = 6000;
                match text.char_indices().nth(MOST) {
                    Some((cut, _)) => format!("{}…", &text[..cut]),
                    None => text,
                }
            })
    })
    .await
    .map_err(|error| error.to_string())?;
    state
        .privacy_policy
        .publish_if_current(&stamp, || FilesPassage {
            text,
            policy_stamp: stamp.clone(),
        })
}

/// A stretch of a found recording or video from the moment that matched, as a
/// data URL to play in the preview: 30 s of sound, or 15 s of video.
#[tauri::command]
pub async fn files_clip(
    state: State<'_, Arc<AppState>>,
    path: String,
    kind: String,
    seconds: f64,
) -> Result<FilesStamped<String>, String> {
    use base64::Engine;
    let stamp = state.privacy_policy.snapshot()?;
    let path = indexed(&path)?;
    let video = match kind.as_str() {
        "audio" => false,
        "video" => true,
        _ => return Err("Only recordings and videos play.".into()),
    };
    let scratch_stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_nanos())
        .unwrap_or_default();
    let scratch = service()?
        .app_data_dir()
        .join("files")
        .join("clips")
        .join(scratch_stamp.to_string());
    let value = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let path = indexed(&path.to_string_lossy())?;
        let made = reader()?.clip(
            &path,
            seconds,
            if video { 15.0 } else { 30.0 },
            video,
            &scratch,
        );
        let bytes = made.and_then(|clip| std::fs::read(clip).map_err(|error| error.to_string()));
        let _ = std::fs::remove_dir_all(&scratch);
        let bytes = bytes?;
        indexed(&path.to_string_lossy())?;
        if bytes.len() > 12_000_000 {
            return Err("This clip is too big to play here; open the file instead.".into());
        }
        let mime = if video { "video/mp4" } else { "audio/mp4" };
        Ok(format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    })
    .await
    .map_err(|error| error.to_string())??;
    state
        .privacy_policy
        .publish_if_current(&stamp, || FilesStamped {
            value,
            policy_stamp: stamp.clone(),
        })
}

/// Drags a found file out of FNDR into Finder, Mail or a chat, as DigUp's
/// rows do. `icon` is the row's thumbnail (a PNG data URL); without one,
/// Quick Look draws one. Only files in the Files index can be dragged.
#[tauri::command]
pub async fn files_drag(
    app: AppHandle,
    window: tauri::Window,
    path: String,
    icon: Option<String>,
) -> Result<(), String> {
    let path = indexed(&path)?;
    drag_out(app, window, path, icon).await
}

#[cfg(target_os = "macos")]
async fn drag_out(
    app: AppHandle,
    window: tauri::Window,
    path: PathBuf,
    icon: Option<String>,
) -> Result<(), String> {
    use base64::Engine;
    let png = match icon
        .as_deref()
        .and_then(|url| url.strip_prefix("data:image/png;base64,"))
    {
        Some(data) => base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|error| error.to_string())?,
        None => {
            let file = path.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let file = indexed(&file.to_string_lossy())?;
                reader()?.thumbnail(&file, 64)
            })
            .await
            .map_err(|error| error.to_string())??
        }
    };
    let (done, result) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        if let Err(error) = indexed(&path.to_string_lossy()) {
            let _ = done.send(Err(error));
            return;
        }
        let started = drag::start_drag(
            &window,
            drag::DragItem::Files(vec![path]),
            drag::Image::Raw(png),
            |_, _| {},
            drag::Options::default(),
        )
        .map_err(|error| error.to_string());
        let _ = done.send(started);
    })
    .map_err(|error| error.to_string())?;
    result.recv().map_err(|error| error.to_string())?
}

#[cfg(not(target_os = "macos"))]
async fn drag_out(
    _app: AppHandle,
    _window: tauri::Window,
    _path: PathBuf,
    _icon: Option<String>,
) -> Result<(), String> {
    Err("Dragging files out works on macOS only.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_queries_do_not_relabel_file_modification_time() {
        let apps = vec!["Chrome".to_string()];
        let now = chrono::Local::now();
        assert!(requires_observation_filter(
            "what I saw Tuesday in Chrome",
            &apps,
            now
        ));
        assert!(requires_observation_filter(
            "embeddings PDF I read last Tuesday",
            &apps,
            now
        ));
        assert!(!requires_observation_filter("today.md", &apps, now));
        assert!(!requires_observation_filter(
            "Tuesday report.pdf",
            &apps,
            now
        ));
        assert!(!requires_observation_filter(
            "\"Tuesday report.pdf\"",
            &apps,
            now
        ));
        assert!(!requires_observation_filter(
            "code: Tuesday in Chrome",
            &apps,
            now
        ));
    }

    #[test]
    fn file_blocklist_matches_current_path_patterns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Personal");
        std::fs::create_dir(&path).unwrap();
        assert!(path_allowed(&path, &[]));
        assert!(!path_allowed(&path, &["personal".into()]));
    }
    #[test]
    fn observation_query_keeps_quoted_titles_and_code_literals() {
        assert_eq!(
            observation_content_query("PDF I read about embeddings"),
            "PDF embeddings"
        );
        assert_eq!(
            observation_content_query("I saw \"What I Read\" yesterday.md read()"),
            "\"What I Read\" yesterday.md read()"
        );
    }
    #[test]
    fn failed_preview_removes_scratch_for_reader_and_read_errors() {
        let root = tempfile::tempdir().unwrap();
        let reader_failure: Result<(), String> = with_preview_scratch(root.path(), |scratch| {
            std::fs::write(scratch.join("partial.png"), b"private").unwrap();
            Err("reader failed".into())
        });
        assert!(reader_failure.is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        let read_failure: Result<(), String> = with_preview_scratch(root.path(), |scratch| {
            std::fs::write(scratch.join("partial.png"), b"private").unwrap();
            std::fs::read(scratch.join("missing.png"))
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
        assert!(read_failure.is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
