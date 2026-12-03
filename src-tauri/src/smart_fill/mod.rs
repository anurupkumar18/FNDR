//! Smart Fill: press Command twice in any text box and FNDR writes the text.
//!
//! The person is in Messages, a form or a mail draft with the cursor in a
//! text box. Two taps of Command read the focused window text, pull
//! the few memories that bear on it, ask the configured AI provider for
//! the text, and write it into the box. A glow follows the caret while it
//! works. Esc, or two more taps, stops it and puts back what was there.
//!
//! Off until the person turns it on in Settings. A password field, an app on
//! the blocklist and FNDR itself are never touched. Both backends receive text
//! only until a verified focused-window screenshot path is available.

mod backend;
pub mod double_tap;
pub mod files;
pub mod form;
pub mod monitor;
pub mod overlay;
pub mod prompt;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tauri::{AppHandle, Manager};

use crate::accessibility::fill::{self, FocusedField};
use crate::accessibility::form as accessibility_form;
use crate::privacy::Blocklist;
use crate::AppState;
use monitor::Signal;
use prompt::{FillContext, MemoryNote};

/// Configured-provider turn budget; setup and fallback share the outer deadline.
const CODEX_TIMEOUT: Duration = Duration::from_secs(45);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Most bytes of a memory's stored page text read for one note.
const VERBATIM_NOTE_BYTES: usize = 3_000;
/// How much of the screen's text goes to the model.
const SCREEN_TEXT_CHARS: usize = 6_000;
/// Less on-screen text than this counts as "Accessibility read nothing".
const MIN_SCREEN_TEXT_CHARS: usize = 40;
/// Accessibility walk budget: time and elements. A mail page in a browser is
/// thousands of elements, far more than the default allows.
const AX_WALK_TIME: Duration = Duration::from_millis(400);
const AX_WALK_NODES: usize = 20_000;
/// No whole-display screenshot fallback: unrelated windows may be private.
const UNREADABLE_WINDOW_HINT: &str = "Smart Fill can't read this window's text. Enable Accessibility for FNDR, then focus a readable message or form and try again.";
/// How long Smart Fill spends finding a form's fields, and how many elements
/// it looks at: a long page is thousands.
const FORM_WALK_TIME: Duration = Duration::from_millis(900);
const FORM_WALK_NODES: usize = 40_000;
/// ChatGPT's turn for a whole form is longer than for one box.
const FORM_CODEX_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the word-by-word reveal takes in total, however long the text.
const REVEAL_TOTAL: Duration = Duration::from_millis(1_800);

static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Whether Smart Fill is on.
#[tauri::command]
pub async fn get_smart_fill_enabled(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<bool, String> {
    Ok(state.config.read().autofill.smart_fill)
}

/// Turns Smart Fill on or off, saves it, and starts or stops the Command
/// watch. It touches only this setting, not Auto-fill's shortcut.
#[tauri::command]
pub async fn set_smart_fill_enabled(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<bool, String> {
    {
        let mut config = state.config.write();
        let previous = config.autofill.smart_fill;
        config.autofill.smart_fill = enabled;
        if let Err(err) = config.save() {
            config.autofill.smart_fill = previous;
            return Err(err.to_string());
        }
    }
    if !enabled {
        cancel_running();
    }
    apply_setting(&app, enabled);
    Ok(enabled)
}

/// How many personal details Smart Fill has saved, for Settings.
#[tauri::command]
pub async fn saved_details_count(state: tauri::State<'_, Arc<AppState>>) -> Result<usize, String> {
    Ok(crate::profile_facts::usable_count(
        state.app_data_dir.as_path(),
    ))
}

/// Forgets every saved personal detail.
#[tauri::command]
pub async fn forget_saved_details(state: tauri::State<'_, Arc<AppState>>) -> Result<usize, String> {
    let fence = state.begin_privacy_mutation();
    let result = crate::profile_facts::forget_all(state.app_data_dir.as_path());
    fence.finish();
    result.map_err(|err| err.to_string())?;
    Ok(0)
}

/// Starts or stops the Command watch to match the setting.
pub fn apply_setting(app: &AppHandle, enabled: bool) {
    let handle = app.clone();
    let on_signal: Arc<dyn Fn(Signal) + Send + Sync> =
        Arc::new(move |signal| on_signal(&handle, signal));
    if enabled && !crate::accessibility::has_accessibility_permission() {
        tracing::warn!("Smart Fill is on but FNDR has no Accessibility permission");
    }
    if let Err(err) = monitor::set(app, enabled, on_signal) {
        tracing::warn!("Smart Fill could not change its Command watch: {err}");
    }
}

fn on_signal(app: &AppHandle, signal: Signal) {
    match signal {
        Signal::Escape => cancel_running(),
        Signal::DoubleTap => {
            if RUNNING.load(Ordering::SeqCst) {
                cancel_running();
                return;
            }
            let handle = app.clone();
            tauri::async_runtime::spawn(async move { run(handle).await });
        }
    }
}

fn cancel_running() {
    if let Some(flag) = CANCEL.lock().as_ref() {
        flag.store(true, Ordering::SeqCst);
    }
}

/// What a finished request tells the glow.
enum Outcome {
    Written,
    /// A form was filled; the sentence says how much.
    Filled(String),
    /// Nothing to say: a stray double tap, or the setting is off.
    Silent,
    Stopped,
    Nothing(&'static str),
    Failed(String),
}

async fn run(app: AppHandle) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *CANCEL.lock() = Some(cancel.clone());

    overlay::hide_for_capture(&app);
    let outcome = fill_the_field(&app, cancel.clone()).await;
    cancel.store(true, Ordering::SeqCst);

    *CANCEL.lock() = None;
    RUNNING.store(false, Ordering::SeqCst);
    match outcome {
        Outcome::Written => {
            tracing::info!("smart_fill:wrote the reply");
            overlay::finish(&app, "done", None)
        }
        Outcome::Filled(message) => overlay::finish(&app, "done", Some(message)),
        Outcome::Silent => {}
        Outcome::Stopped => overlay::finish(&app, "stopped", None),
        Outcome::Nothing(message) => overlay::finish(&app, "notice", Some(message.to_string())),
        Outcome::Failed(message) => {
            tracing::info!("Smart Fill stopped: {message}");
            overlay::finish(&app, "error", Some(message));
        }
    }
}

#[derive(Clone)]
struct RequestGuard {
    state: Arc<AppState>,
    stamp: crate::privacy::policy::PolicyStamp,
    control: crate::inference::InferenceRunControl,
    pid: i32,
    app_name: String,
    window_title: String,
    bundle_id: Option<String>,
    document_url: Option<String>,
    window: Arc<Mutex<crate::accessibility::AxElement>>,
}

impl RequestGuard {
    fn current(&self) -> bool {
        let config = self.state.config.read();
        self.control.check().is_ok()
            && config.autofill.smart_fill
            && !self.state.is_incognito.load(Ordering::SeqCst)
            && !Blocklist::is_blocked(&self.app_name, &config.blocklist)
            && !Blocklist::is_context_blocked(
                self.document_url.as_deref(),
                Some(&self.window_title),
                &config.blocklist,
            )
            && self.state.privacy_policy.is_current(&self.stamp)
    }

    fn context_current(&self) -> bool {
        self.current()
            && whose_box(self.pid).is_ok_and(|live| {
                context_matches(
                    (
                        &self.app_name,
                        self.bundle_id.as_deref(),
                        &self.window_title,
                        self.document_url.as_deref(),
                    ),
                    (
                        &live.app_name,
                        live.bundle_id.as_deref(),
                        &live.window_title,
                        live.document_url.as_deref(),
                    ),
                    *self.window.lock() == live.window,
                )
            })
    }

    async fn revalidate_context(&self) -> bool {
        let guard = self.clone();
        self.wait(tokio::task::spawn_blocking(move || guard.context_current()))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
    }

    async fn wait<T>(&self, future: impl std::future::Future<Output = T>) -> Result<T, String> {
        backend::current(&self.control, || self.current(), future).await
    }
}

async fn fill_the_field(app: &AppHandle, cancel: Arc<AtomicBool>) -> Outcome {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return Outcome::Failed("FNDR is still starting.".to_string());
    };
    let state = state.inner().clone();
    let control = crate::inference::InferenceRunControl {
        cancelled: cancel.clone(),
        deadline: Instant::now() + REQUEST_TIMEOUT,
    };
    let stamp = match state.privacy_policy.snapshot() {
        Ok(stamp) => stamp,
        Err(_) => return Outcome::Stopped,
    };
    if state.privacy_policy.bind_cancel(&stamp, &cancel).is_err() {
        return Outcome::Stopped;
    }
    let (enabled, blocklist) = {
        let config = state.config.read();
        (config.autofill.smart_fill, config.blocklist.clone())
    };
    if !enabled {
        return Outcome::Silent;
    }
    if state.is_incognito.load(Ordering::SeqCst) {
        return Outcome::Nothing("Smart Fill is paused while Private Mode is on.");
    }

    let Some(front_pid) = tokio::task::spawn_blocking(fill::frontmost)
        .await
        .ok()
        .flatten()
        .filter(|pid| *pid != std::process::id() as i32)
    else {
        return Outcome::Silent;
    };

    // Who owns the window is read first; nothing else is read or sent from an
    // app on the blocklist.
    let whose = tokio::task::spawn_blocking(move || whose_box(front_pid)).await;
    let whose = match whose {
        Ok(Ok(whose)) => whose,
        Ok(Err(message)) => return Outcome::Failed(message),
        Err(_) => return Outcome::Failed("The window could not be read.".into()),
    };
    if Blocklist::is_blocked(&whose.app_name, &blocklist)
        || Blocklist::is_context_blocked(
            whose.document_url.as_deref(),
            Some(&whose.window_title),
            &blocklist,
        )
    {
        return Outcome::Nothing("This app is on FNDR's blocklist.");
    }

    if whose.app_name.trim().is_empty() {
        return Outcome::Nothing("The focused app could not be identified.");
    }
    let guard = RequestGuard {
        state: state.clone(),
        stamp,
        control,
        pid: front_pid,
        app_name: whose.app_name.clone(),
        window_title: whose.window_title.clone(),
        bundle_id: whose.bundle_id.clone(),
        document_url: whose.document_url.clone(),
        window: Arc::new(Mutex::new(whose.window.clone())),
    };
    if !guard.revalidate_context().await {
        return Outcome::Stopped;
    }

    // A form in the window: fill all of it from memory.
    let fields = tokio::task::spawn_blocking(move || {
        accessibility_form::discover(front_pid, FORM_WALK_TIME, FORM_WALK_NODES)
    })
    .await
    .unwrap_or_default();
    let blank = form::blank_form_fields(&fields);
    let field = match tokio::task::spawn_blocking(fill::focused_field).await {
        Ok(Ok(field)) if field.pid == front_pid => field,
        Ok(Err(refusal)) if refusal.show => return Outcome::Nothing(refusal.message),
        _ => return Outcome::Silent,
    };
    if form::off_limits(&field.label, "") {
        return Outcome::Nothing("Smart Fill leaves this field for you.");
    }
    if !guard.revalidate_context().await {
        return Outcome::Stopped;
    }
    if form::looks_like_form(blank, field.role == "AXTextArea") {
        return fill_the_form(app, &state, guard, fields, field).await;
    }

    let gathered = {
        let pid = field.pid;
        let label = field.label.clone();
        tokio::task::spawn_blocking(move || gather(pid, whose, label)).await
    };
    let Ok(gathered) = gathered else {
        return Outcome::Failed("The screen could not be read.".to_string());
    };
    if !guard.revalidate_context().await {
        return Outcome::Stopped;
    }
    let text_chars = gathered.screen_text.trim().chars().count();
    tracing::info!(
        text_chars,
        web_field = field.web,
        app = %gathered.app_name,
        role = %field.role,
        label_chars = gathered.field_label.chars().count(),
        value_chars = field.value.chars().count(),
        "smart_fill:read the screen"
    );
    let basic_field = crate::profile_facts::basic_detail_key(&gathered.field_label).is_some()
        && field.value.trim().is_empty();
    if !readable_fill_context(text_chars, basic_field) {
        return Outcome::Nothing(UNREADABLE_WINDOW_HINT);
    }
    if cancel.load(Ordering::SeqCst) {
        return Outcome::Stopped;
    }

    let caret = fill::caret_rect(field.pid);
    overlay::begin(app, caret);

    let notes = match guard.wait(memory_notes(&state, &gathered)).await {
        Ok(notes) => notes,
        Err(_) => return Outcome::Stopped,
    };
    let user_text = prompt::user_text(&FillContext {
        app_name: &gathered.app_name,
        window_title: &gathered.window_title,
        field_label: &gathered.field_label,
        current_value: &field.value,
        screen_text: &gathered.screen_text,
        notes: &notes,
    });
    let local_text = prompt::local_reply_user_text(&FillContext {
        app_name: &gathered.app_name,
        window_title: &gathered.window_title,
        field_label: &gathered.field_label,
        current_value: &field.value,
        screen_text: &gathered.screen_text,
        notes: &notes,
    });
    let local_field = form::FieldInfo {
        index: 0,
        kind: accessibility_form::FieldKind::Text,
        label: gathered.field_label.clone(),
        dom_id: String::new(),
        current: field.value.clone(),
    };
    let free_text = crate::profile_facts::basic_detail_key(&gathered.field_label).is_none()
        && (field.role == "AXTextArea"
            || matches!(
                gathered.field_label.trim().to_ascii_lowercase().as_str(),
                "message" | "reply" | "compose message"
            ));
    if !guard.revalidate_context().await {
        return Outcome::Stopped;
    }
    let answer = backend::answer(&guard.control, || guard.current(),
        || crate::ipc::commands::codex_account::answer_smart_fill_with_codex(
            user_text, None, cancel.clone(), CODEX_TIMEOUT),
        || async {
            if !guard.revalidate_context().await { return Err(backend::STOPPED.into()); }
            if !free_text {
                let details = local_details(&guard).await?;
                return backend::basic_values(&[local_field], &details).into_iter().next()
                    .map(|(_, value)| value)
                    .ok_or_else(|| "On-device filling needs an unambiguous saved name or email for this field.".into());
            }
            if text_chars < MIN_SCREEN_TEXT_CHARS {
                return Err("On-device Smart Fill can't read enough text in this window. It cannot use the screenshot.".into());
            }
            let mut local_control = guard.control.clone();
            local_control.deadline = local_control.deadline.min(Instant::now() + Duration::from_secs(30));
            if !guard.current() { return Err(backend::STOPPED.into()); }
            let raw = backend::current(&local_control, || guard.current(), crate::inference::foundation::smart_fill_reply(state.clone(), local_text, local_control.clone())).await??;
            if raw.trim().is_empty() { return Err("On-device Smart Fill could not prepare a reply from this text.".into()); }
            Ok(raw)
        }, |label| overlay::progress(app, caret, if label == "On-device" && free_text { "On-device · short reply" } else { label })).await;
    if !guard.current() {
        return Outcome::Stopped;
    }
    let answer = match answer {
        Ok(answer) => answer.raw,
        Err(message) => return Outcome::Failed(message),
    };
    let cleaned = if free_text {
        prompt::clean_reply_for_screen(&answer, &gathered.screen_text)
    } else {
        prompt::clean_reply(&answer)
    };
    let Some(reply) = cleaned else {
        tracing::info!(
            answer_chars = answer.chars().count(),
            "smart_fill:no text to write"
        );
        return Outcome::Nothing("Smart Fill could not tell what to write in this box.");
    };

    tracing::info!(
        reply_chars = reply.chars().count(),
        web_field = field.web,
        "smart_fill:writing the reply"
    );
    let handle = app.clone();
    let revealed =
        tokio::task::spawn_blocking(move || reveal(&handle, &field, &reply, &guard)).await;
    match revealed {
        Ok(outcome) => outcome,
        Err(_) => Outcome::Failed("Writing stopped unexpectedly.".to_string()),
    }
}

/// Fills a whole form from what memory states: the fields and the notes go to
/// the configured provider (no screenshot), then each permitted value is written
/// into its field in order.
async fn fill_the_form(
    app: &AppHandle,
    state: &Arc<AppState>,
    guard: RequestGuard,
    fields: Vec<accessibility_form::FormField>,
    original_focus: FocusedField,
) -> Outcome {
    let infos = form::model_fields(&fields);
    let uploads = form::upload_fields(&fields);
    overlay::begin(app, None);
    overlay::progress(app, None, "Looking through your memory");

    // For a form with file boxes, the names of the person's recent files go to
    // the model too (names only), so it can say which one a box is asking for.
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let files = match (&home, uploads.is_empty()) {
        (Some(home), false) => {
            let home = home.clone();
            tokio::task::spawn_blocking(move || files::candidates(&home, files::MAX_CANDIDATES))
                .await
                .unwrap_or_default()
        }
        _ => Vec::new(),
    };
    let file_labels: Vec<String> = match &home {
        Some(home) => files.iter().map(|file| files::label(home, file)).collect(),
        None => Vec::new(),
    };

    let notes = match guard.wait(form_notes(state, &infos)).await {
        Ok(notes) => notes,
        Err(_) => return Outcome::Stopped,
    };
    tracing::info!(
        fields = infos.len(),
        uploads = uploads.len(),
        files = file_labels.len(),
        notes = notes.len(),
        note_apps = %notes
            .iter()
            .map(|note| format!("{}:{}", note.app_name, note.text.chars().count()))
            .collect::<Vec<_>>()
            .join(","),
        "smart_fill:form read the fields and memory"
    );
    if !guard.revalidate_context().await {
        return Outcome::Stopped;
    }
    let answer = backend::answer(
        &guard.control,
        || guard.current(),
        || {
            crate::ipc::commands::codex_account::answer_smart_fill_form_with_codex(
                form::user_text(&infos, &notes, &uploads, &file_labels),
                guard.control.cancelled.clone(),
                FORM_CODEX_TIMEOUT,
            )
        },
        || async {
            if !guard.revalidate_context().await {
                return Err(backend::STOPPED.into());
            }
            let details = local_details(&guard).await?;
            let values: std::collections::BTreeMap<String, String> =
                backend::basic_values(&infos, &details)
                    .into_iter()
                    .map(|(id, value)| (id.to_string(), value))
                    .collect();
            Ok(serde_json::json!({"values": values}).to_string())
        },
        |label| overlay::progress(app, None, label),
    )
    .await;
    if !guard.current() {
        return Outcome::Stopped;
    }
    let answer = match answer {
        Ok(answer) => answer,
        Err(message) => return Outcome::Failed(message),
    };
    let local = answer.local;
    let answer = answer.raw;
    let values = form::parse_values(&answer, &infos);
    let suggestions: Vec<String> = form::parse_files(&answer, &uploads, file_labels.len())
        .into_iter()
        .filter_map(|(field, file)| {
            let label = uploads.iter().find(|(index, _)| *index == field)?.1.clone();
            let name = file_labels.get(file)?;
            Some(format!("{}: {}", label.trim_end_matches(['*', ' ']), name))
        })
        .take(2)
        .collect();
    tracing::info!(
        values = values.len(),
        fields = infos.len(),
        suggested_files = suggestions.len(),
        "smart_fill:form values from memory"
    );
    if values.is_empty() {
        return if suggestions.is_empty() {
            Outcome::Nothing(if local {
                "On-device filling found no unambiguous saved name or email. Other fields are left for you."
            } else {
                "FNDR's memory doesn't state what this form asks for."
            })
        } else {
            Outcome::Filled(format!("Attach: {}", suggestions.join(" | ")))
        };
    }

    let handle = app.clone();
    let total = values.len();
    let written = tokio::task::spawn_blocking(move || {
        if !guard.context_current()
            || !fill::target_is_current(&original_focus, &original_focus.value)
        {
            return (0, true);
        }
        fill::with_clipboard_restored(|| {
            write_form(&handle, &fields, &values, &guard, &original_focus)
        })
    })
    .await;
    match written {
        Ok((count, stopped)) if stopped => {
            tracing::info!(count, "smart_fill:form stopped");
            Outcome::Stopped
        }
        Ok((count, _)) => {
            let mut message = format!(
                "Filled {count} of {} fields{}",
                infos.len(),
                if local {
                    " on-device (saved name/email only)"
                } else {
                    ""
                }
            );
            if !suggestions.is_empty() {
                message.push_str(&format!(". Attach: {}", suggestions.join(" | ")));
            }
            Outcome::Filled(message)
        }
        Err(_) => Outcome::Failed(format!(
            "Filling stopped unexpectedly after {total} values."
        )),
    }
}

/// Writes each value into its field, announcing progress. Returns how many
/// went in and whether Esc stopped it. A field that refuses is skipped.
fn write_form(
    app: &AppHandle,
    fields: &[accessibility_form::FormField],
    values: &[(usize, String)],
    guard: &RequestGuard,
    original_focus: &FocusedField,
) -> (usize, bool) {
    let total = values.len();
    let mut done = 0;
    let mut previous: Option<(&accessibility_form::FormField, String)> = None;
    for (position, (index, text)) in values.iter().enumerate() {
        let focus_unchanged = match &previous {
            Some((field, value)) => {
                fill::focused_is_element(guard.pid, &field.element)
                    && accessibility_form::current_value(field) == *value
            }
            None => fill::target_is_current(original_focus, &original_focus.value),
        };
        if !guard.context_current() || !focus_unchanged {
            return (done, true);
        }
        let Some(field) = fields.iter().find(|field| field.index == *index) else {
            continue;
        };
        let text = match field.kind {
            accessibility_form::FieldKind::Date => match form::date_keystrokes(text) {
                Some(digits) => digits,
                None => continue,
            },
            _ => text.clone(),
        };
        overlay::progress(app, None, &format!("Filling {} of {total}", position + 1));
        match accessibility_form::write_checked(field, guard.pid, &text, || guard.context_current())
        {
            Ok(()) => {
                done += 1;
                if !fill::focused_is_element(guard.pid, &field.element) {
                    return (done, true);
                }
                previous = Some((field, accessibility_form::current_value(field)));
            }
            Err(message) => {
                tracing::debug!("Smart Fill stopped at a changed field: {message}");
                return (done, true);
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    (done, false)
}

async fn local_details(guard: &RequestGuard) -> Result<Vec<crate::profile_facts::Detail>, String> {
    let dir = guard.state.app_data_dir.clone();
    let blocklist = guard.state.config.read().blocklist.clone();
    guard
        .wait(tokio::task::spawn_blocking(move || {
            crate::profile_facts::explicit_basic_details(dir.as_path(), &blocklist)
        }))
        .await?
        .map_err(|_| "Saved details could not be read.".into())
}

/// The notes that may state what a form asks for: a few searches built from
/// the field labels and the usual personal details, through the one retrieval
/// function so the blocklist and quality rules apply.
async fn form_notes(state: &AppState, fields: &[form::FieldInfo]) -> Vec<MemoryNote> {
    let mut queries: Vec<String> = vec![
        "my full name email phone number".to_string(),
        "my date of birth".to_string(),
        "my home address city state zip country".to_string(),
        "my university degree major graduation".to_string(),
        "my passport number nationality".to_string(),
    ];
    let labels: Vec<&str> = fields.iter().map(|field| field.label.as_str()).collect();
    for chunk in labels.chunks(6).take(4) {
        queries.push(format!("my {}", chunk.join(" ")));
    }
    let mut seen = std::collections::HashSet::new();
    let mut notes = Vec::new();
    for query in queries {
        let Ok(results) = crate::ipc::commands::search::search_ranked_results(
            state,
            &query,
            Some("365d"),
            None,
            5,
        )
        .await
        else {
            continue;
        };
        for result in results {
            if !seen.insert(result.id.clone()) {
                continue;
            }
            notes.push(note_for(state, result).await);
        }
    }
    // The person's own saved details come first: they are what a form asks for.
    if let Some(text) = crate::profile_facts::saved_details_text_permitted(
        state.app_data_dir.as_path(),
        &state.config.read().blocklist,
    ) {
        notes.insert(
            0,
            MemoryNote {
                app_name: "Saved details".to_string(),
                window_title: "the person's own".to_string(),
                text,
                full_text: None,
            },
        );
    }
    notes
}

/// Metadata only. No pixels, OCR, or inferred labels are read before policy admission.
struct Whose {
    app_name: String,
    bundle_id: Option<String>,
    window_title: String,
    document_url: Option<String>,
    window: crate::accessibility::AxElement,
}

fn whose_box(pid: i32) -> Result<Whose, String> {
    if fill::frontmost() != Some(pid) {
        return Err("Focus changed".into());
    }
    let window = fill::window_identity(pid).ok_or("The focused window could not be identified.")?;
    let context = crate::capture::macos::get_frontmost_app_info_fresh();
    let native =
        crate::accessibility::focused_window_snapshot(Some(pid)).ok_or("Window unavailable")?;
    let title = native
        .title
        .filter(|title| !title.trim().is_empty())
        .ok_or("Window unavailable")?;
    if !context.window_title_verified
        || context.window_title != title
        || !fill::window_is_current(pid, &window)
    {
        return Err("Window changed".into());
    }
    if !browser_document_is_known(
        browser_context(&context.app_name, context.bundle_id.as_deref()),
        native.document_url.as_deref(),
    ) {
        return Err("Smart Fill can't verify this browser page's address. Try a window that exposes its address to Accessibility.".into());
    }
    Ok(Whose {
        app_name: context.app_name,
        bundle_id: context.bundle_id,
        window_title: title,
        document_url: native.document_url,
        window,
    })
}

fn readable_fill_context(text_chars: usize, basic_field: bool) -> bool {
    basic_field || text_chars >= MIN_SCREEN_TEXT_CHARS
}

fn context_matches(
    expected: (&str, Option<&str>, &str, Option<&str>),
    live: (&str, Option<&str>, &str, Option<&str>),
    same_window: bool,
) -> bool {
    same_window && expected == live
}

fn browser_context(app: &str, bundle: Option<&str>) -> bool {
    crate::browsers::is_browser(app) || bundle.is_some_and(crate::browsers::is_browser)
}

fn browser_document_is_known(browser: bool, document: Option<&str>) -> bool {
    !browser
        || document
            .and_then(|value| url::Url::parse(value).ok())
            .is_some_and(|url| {
                matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
                    || url.scheme() == "file" && !url.path().is_empty()
            })
}

struct Gathered {
    app_name: String,
    window_title: String,
    field_label: String,
    screen_text: String,
}

fn gather(pid: i32, whose: Whose, field_label: String) -> Gathered {
    let screen_text = if fill::window_is_current(pid, &whose.window) {
        crate::accessibility::focused_text_budgeted(
            pid,
            SCREEN_TEXT_CHARS,
            AX_WALK_TIME,
            AX_WALK_NODES,
        )
        .map(|read| read.text)
        .unwrap_or_default()
    } else {
        String::new()
    };
    let screen_text = if fill::window_is_current(pid, &whose.window) {
        screen_text
    } else {
        String::new()
    };
    Gathered {
        app_name: whose.app_name,
        window_title: whose.window_title,
        field_label,
        screen_text,
    }
}

/// The few memories that bear on what is on screen. Goes through the one
/// retrieval function, so the blocklist and quality rules apply.
async fn memory_notes(state: &AppState, gathered: &Gathered) -> Vec<MemoryNote> {
    let tail: String = gathered
        .screen_text
        .chars()
        .rev()
        .take(300)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let query = format!(
        "{} {} {}",
        gathered.window_title, gathered.field_label, tail
    );
    if query.trim().is_empty() {
        return Vec::new();
    }
    match crate::ipc::commands::search::search_ranked_results(
        state,
        query.trim(),
        Some("90d"),
        None,
        4,
    )
    .await
    {
        Ok(results) => {
            let mut notes = Vec::new();
            for result in results {
                notes.push(note_for(state, result).await);
            }
            notes
        }
        Err(err) => {
            tracing::debug!("Smart Fill went without memories: {err}");
            Vec::new()
        }
    }
}

/// What a memory said, as the model should read it. Search results carry only
/// a short summary of a capture ("reviewed some details" states none of them);
/// the page's own text is kept as chunks beside the memory. The chunks win when
/// they hold more than the summary.
async fn note_for(state: &AppState, result: crate::storage::SearchResult) -> MemoryNote {
    let chunks = state
        .store
        .list_chunks_for_memory(&result.id)
        .await
        .unwrap_or_default();
    let from_chunks = chunks
        .iter()
        .map(|chunk| chunk.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let summary = [&result.clean_text, &result.text, &result.snippet]
        .into_iter()
        .max_by_key(|text| text.trim().chars().count())
        .cloned()
        .unwrap_or_default();
    tracing::info!(
        app = %result.app_name,
        chunks = chunks.len(),
        chunk_chars = from_chunks.chars().count(),
        summary_chars = summary.chars().count(),
        "smart_fill:note text"
    );
    let text = if from_chunks.chars().count() > summary.chars().count() {
        from_chunks
    } else {
        summary
    };
    // The page text FNDR kept for this memory (ADR 036), when the switch is on
    // and the memory is visible: the exact values the summary leaves out.
    let full_text = crate::verbatim::text_for_memory(state, &result.id, VERBATIM_NOTE_BYTES)
        .await
        .unwrap_or(None);
    MemoryNote {
        app_name: result.app_name,
        window_title: result.window_title,
        text,
        full_text,
    }
}

/// Cumulative prefixes of `text`, a couple of words further each step, the
/// last one being the whole text.
fn reveal_steps(text: &str) -> Vec<String> {
    const WORDS_PER_STEP: usize = 2;
    let mut steps = Vec::new();
    let mut words_seen = 0;
    let mut end = 0;
    for piece in text.split_inclusive(char::is_whitespace) {
        end += piece.len();
        if !piece.trim().is_empty() {
            words_seen += 1;
        }
        if words_seen % WORDS_PER_STEP == 0 && piece.ends_with(char::is_whitespace) {
            steps.push(text[..end].trim_end().to_string());
        }
    }
    if steps.last().map(String::as_str) != Some(text) {
        steps.push(text.to_string());
    }
    steps.dedup();
    steps
}

fn step_delay(steps: usize) -> Duration {
    let per_step = REVEAL_TOTAL / steps.max(1) as u32;
    per_step.clamp(Duration::from_millis(15), Duration::from_millis(70))
}

/// Writes the reply into the field, word by word when the app keeps what is
/// set through Accessibility and as one paste when it does not. Esc puts back
/// the text the field held.
fn reveal(app: &AppHandle, field: &FocusedField, reply: &str, guard: &RequestGuard) -> Outcome {
    if !guard.context_current() || !fill::target_is_current(field, &field.value) {
        return Outcome::Stopped;
    }
    if field.web {
        return paste_whole(app, field, reply, guard);
    }
    let steps = reveal_steps(reply);
    let delay = step_delay(steps.len());
    let mut expected = field.value.clone();
    for (index, step) in steps.iter().enumerate() {
        if !guard.current() {
            // Cancellation restores only our own last prefix in the original field.
            if expected != field.value && fill::target_is_current(field, &expected) {
                let _ = fill::set_value_checked(field, &expected, &field.value);
            }
            return Outcome::Stopped;
        }
        if !guard.context_current() || !fill::target_is_current(field, &expected) {
            return Outcome::Stopped;
        }
        match fill::set_value_checked(field, &expected, step) {
            Ok(()) => expected = step.clone(),
            Err(_) if index == 0 && fill::target_is_current(field, &field.value) => {
                return paste_whole(app, field, reply, guard)
            }
            Err(_) => {
                return Outcome::Nothing(
                    "The text box changed or refused the reply. Run Smart Fill again.",
                )
            }
        }
        overlay::follow(app, fill::caret_rect(field.pid));
        std::thread::sleep(delay);
    }
    Outcome::Written
}

fn paste_whole(
    app: &AppHandle,
    field: &FocusedField,
    reply: &str,
    guard: &RequestGuard,
) -> Outcome {
    if !guard.context_current() {
        return Outcome::Stopped;
    }
    match fill::paste_checked(field, &field.value, reply) {
        Ok(()) => {
            overlay::follow(app, fill::caret_rect(field.pid));
            Outcome::Written
        }
        Err(_) => {
            Outcome::Nothing("The text box changed or refused the reply. Run Smart Fill again.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_basic_fields_can_use_saved_details_but_sparse_free_text_cannot() {
        assert!(readable_fill_context(0, true));
        assert!(!readable_fill_context(0, false));
        assert!(!readable_fill_context(39, false));
        assert!(readable_fill_context(40, false));
    }

    #[test]
    fn changed_window_or_document_cannot_reuse_the_old_authorization() {
        let original = (
            "Browser",
            Some("test.browser"),
            "Public",
            Some("https://public.test"),
        );
        assert!(context_matches(original, original, true));
        assert!(
            !context_matches(original, original, false),
            "identical titles do not identify a window"
        );
        assert!(!context_matches(
            original,
            (
                "Browser",
                Some("test.browser"),
                "Public",
                Some("https://private.test")
            ),
            true
        ));
        assert!(!context_matches(
            original,
            (
                "Browser",
                Some("test.browser"),
                "Private",
                Some("https://public.test")
            ),
            true
        ));
    }

    #[test]
    fn browser_missing_or_unparseable_address_is_not_authorized() {
        assert!(browser_context(
            "Renamed application",
            Some("com.google.Chrome")
        ));
        assert!(!browser_document_is_known(
            browser_context("Renamed application", Some("com.google.Chrome")),
            None
        ));
        assert!(!browser_document_is_known(true, None));
        assert!(!browser_document_is_known(true, Some("not a URL")));
        assert!(browser_document_is_known(true, Some("https://public.test")));
        assert!(browser_document_is_known(
            true,
            Some("file:///tmp/synthetic-form.html")
        ));
        assert!(browser_document_is_known(false, None));
    }

    #[test]
    fn the_reveal_grows_two_words_at_a_time_and_ends_on_the_whole_text() {
        let steps = reveal_steps("Sounds good, see you at seven tonight");
        assert_eq!(
            steps,
            vec![
                "Sounds good,".to_string(),
                "Sounds good, see you".to_string(),
                "Sounds good, see you at seven".to_string(),
                "Sounds good, see you at seven tonight".to_string(),
            ]
        );
    }

    #[test]
    fn one_word_is_one_step() {
        assert_eq!(reveal_steps("Yes"), vec!["Yes".to_string()]);
    }

    #[test]
    fn line_breaks_survive_the_reveal() {
        let steps = reveal_steps("Hi Sam,\n\nSee you then");
        assert_eq!(steps.last().unwrap(), "Hi Sam,\n\nSee you then");
        assert!(steps
            .iter()
            .all(|s| "Hi Sam,\n\nSee you then".starts_with(s.as_str())));
    }

    #[test]
    fn long_replies_are_not_slower_than_the_total() {
        let steps = 300;
        assert!(step_delay(steps) * steps as u32 <= Duration::from_millis(300 * 70));
        assert_eq!(step_delay(1), Duration::from_millis(70));
        assert_eq!(step_delay(1_000), Duration::from_millis(15));
    }
}
