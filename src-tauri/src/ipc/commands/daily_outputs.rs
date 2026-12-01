//! Daily outputs shown in the app and sent only after a visible approval.

use crate::outputs::{self, send::SecretStore, OutputFormat, OutputKind};
use crate::AppState;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use tauri::State;

const MAX_RANGE_MS: i64 = 31 * 86_400_000;

fn validate_range(start_ms: i64, end_ms: i64) -> Result<(), String> {
    if start_ms < 0 || end_ms <= start_ms || end_ms - start_ms > MAX_RANGE_MS {
        return Err("Choose a range from one moment up to 31 days.".to_string());
    }
    Ok(())
}

static APPROVAL_DOCS: OnceLock<Mutex<HashMap<String, (String, i64)>>> = OnceLock::new();
fn approval_docs() -> &'static Mutex<HashMap<String, (String, i64)>> {
    APPROVAL_DOCS.get_or_init(|| Mutex::new(HashMap::new()))
}
async fn document(state: &AppState, id: &str) -> Result<outputs::checked::CheckedDoc, String> {
    let entry = outputs::checked::get(id)
        .ok_or_else(|| "That output is no longer open. Generate it again.".to_string())?;
    outputs::checked::admit(state, &entry, || ()).await?;
    Ok(entry)
}
fn render_checked(entry: &outputs::checked::CheckedDoc, format: OutputFormat) -> String {
    let mut text = outputs::render::render(&entry.doc, format, true);
    let note = match entry.coverage {
        "partial" => {
            "Only a bounded selection is shown; some source text or timing may be unavailable."
        }
        "text_unavailable" => {
            "Some source text or timing was unavailable; metadata is shown where permitted."
        }
        "no_eligible_records" => "No eligible captures were found in the selected period.",
        _ => "Only retained source observations are shown.",
    };
    match format {
        OutputFormat::Html => text.push_str(&format!("<p>{note}</p>\n")),
        _ => text.push_str(&format!("\n{note}\n")),
    };
    text
}

fn proposal_for(
    entry: &outputs::checked::CheckedDoc,
    tool: &str,
    recipient: Option<&str>,
    secrets: &dyn SecretStore,
) -> Result<outputs::tools::Proposal, String> {
    let doc = &entry.doc;
    match tool {
        outputs::tools::TOOL_SLACK => outputs::send::slack_proposal(
            secrets,
            &doc.title,
            &render_checked(entry, OutputFormat::PlainText),
        ),
        outputs::tools::TOOL_LINEAR => outputs::send::linear_proposal(
            secrets,
            outputs::send::LINEAR_ENDPOINT,
            &doc.title,
            &render_checked(entry, OutputFormat::Markdown),
        ),
        outputs::tools::TOOL_MAIL => outputs::send::mail_proposal(
            recipient,
            &doc.title,
            &render_checked(entry, OutputFormat::PlainText),
        ),
        _ => Err("That send is not a known output action.".to_string()),
    }
}

async fn perform_send(
    send: &outputs::tools::ApprovedSend,
) -> Result<outputs::send::SendReceipt, String> {
    let secrets = outputs::send::KeychainSecrets;
    let mut receipt = match send.tool.as_str() {
        outputs::tools::TOOL_SLACK => outputs::send::post_slack(send, &secrets).await?,
        outputs::tools::TOOL_LINEAR => {
            outputs::send::create_linear_issue(send, &secrets, outputs::send::LINEAR_ENDPOINT)
                .await?
        }
        outputs::tools::TOOL_MAIL => outputs::send::open_mail_draft(send)?,
        _ => return Err("That send is not a known output action.".to_string()),
    };
    receipt.trust_id = outputs::state::remember_successful_send(
        send,
        &receipt.destination,
        chrono::Utc::now().timestamp_millis(),
    );
    Ok(receipt)
}

#[tauri::command]
pub async fn generate_daily_output(
    state: State<'_, Arc<AppState>>,
    kind: OutputKind,
    start_ms: i64,
    end_ms: i64,
    polish: bool,
) -> Result<outputs::OutputResponse, String> {
    validate_range(start_ms, end_ms)?;
    let _ = polish;
    let stamp = state.privacy_policy.snapshot()?;
    let entry = outputs::checked::prepare(&state, kind, start_ms, end_ms, stamp).await?;
    outputs::checked::admit(&state, &entry, || {
        outputs::checked::remember(entry.clone());
        entry.response()
    })
    .await
}

#[tauri::command]
pub async fn render_daily_output(
    state: State<'_, Arc<AppState>>,
    id: String,
    format: OutputFormat,
) -> Result<String, String> {
    let entry = document(&state, &id).await?;
    let text = render_checked(&entry, format);
    outputs::checked::admit(&state, &entry, || text).await
}

async fn run_checked_export<F>(
    state: Arc<AppState>,
    id: String,
    format: OutputFormat,
    path: std::path::PathBuf,
    write: F,
    #[cfg(test)] before_enqueue: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(test)] enqueued: Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<Option<String>, String>
where
    F: FnOnce(&std::path::Path, &str) -> Result<(), String> + Send + 'static,
{
    let entry = document(&state, &id).await?;
    let text = render_checked(&entry, format);
    outputs::checked::admit(&state, &entry, || ()).await?;
    let stamp = entry.stamp.clone();
    #[cfg(test)]
    if let Some(before_enqueue) = before_enqueue {
        before_enqueue();
    }
    let job = tokio::task::spawn_blocking(move || {
        if !state.privacy_policy.is_current(&stamp) {
            return Err("Privacy settings changed. Generate the output again.".into());
        }
        write(&path, &text)?;
        Ok(Some(path.to_string_lossy().to_string()))
    });
    #[cfg(test)]
    if let Some(enqueued) = enqueued {
        let _ = enqueued.send(());
    }
    job.await
        .map_err(|_| "The export could not be saved.".to_string())?
}

async fn run_checked_send<F, Fut, A>(
    state: Arc<AppState>,
    id: String,
    send: outputs::tools::ApprovedSend,
    allowed: A,
    dispatch: F,
) -> Result<outputs::send::SendReceipt, String>
where
    F: FnOnce(outputs::tools::ApprovedSend) -> Fut,
    Fut: std::future::Future<Output = Result<outputs::send::SendReceipt, String>>,
    A: FnOnce(&outputs::tools::ApprovedSend) -> bool,
{
    let entry = document(&state, &id).await?;
    outputs::checked::admit(&state, &entry, || ()).await?;
    outputs::tools::gate(&send.tool, state.config.read().actions_kill_switch)
        .map_err(|e| e.message())?;
    if !allowed(&send) {
        return Err("Destination is no longer allowed.".into());
    }
    if !state.privacy_policy.is_current(&entry.stamp) {
        return Err("Privacy settings changed. Generate the output again.".into());
    }
    outputs::tools::gate(&send.tool, state.config.read().actions_kill_switch)
        .map_err(|e| e.message())?;
    dispatch(send).await
}

fn destination_still_allowed(send: &outputs::tools::ApprovedSend) -> bool {
    send.target.as_deref().is_some_and(|target| {
        outputs::send::is_destination_allowed(&outputs::send::KeychainSecrets, &send.tool, target)
    })
}

#[tauri::command]
pub async fn save_daily_output(
    state: State<'_, Arc<AppState>>,
    id: String,
    format: OutputFormat,
) -> Result<Option<String>, String> {
    let entry = document(&state, &id).await?;
    let (ext, label) = match format {
        OutputFormat::Markdown => ("md", "Markdown"),
        OutputFormat::PlainText => ("txt", "Plain text"),
        OutputFormat::Html => ("html", "HTML"),
    };
    let filename = format!("FNDR-{}.{}", entry.doc.kind.as_str(), ext);
    let path = tokio::task::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_file_name(filename)
            .add_filter(label, &[ext])
            .save_file()
    })
    .await
    .map_err(|_| "The save dialog closed unexpectedly.".to_string())?;
    let Some(path) = path else { return Ok(None) };
    let entry = document(&state, &id).await?;
    let owned = state.inner().clone();
    let job_id = id.clone();
    let job = outputs::checked::admit(&state, &entry, || {
        tokio::spawn(run_checked_export(
            owned,
            job_id,
            format,
            path,
            outputs::send::write_export,
            #[cfg(test)]
            None,
            #[cfg(test)]
            None,
        ))
    })
    .await?;
    job.await
        .map_err(|_| "The export could not be saved.".to_string())?
}

#[derive(Serialize)]
pub struct OutputDestinationStatus {
    slack_webhook: bool,
    linear_api_key: bool,
    linear_team_id: bool,
}

#[tauri::command]
pub fn output_destination_status() -> OutputDestinationStatus {
    let secrets = outputs::send::KeychainSecrets;
    OutputDestinationStatus {
        slack_webhook: secrets.get(outputs::send::SECRET_SLACK_WEBHOOK).is_some(),
        linear_api_key: secrets.get(outputs::send::SECRET_LINEAR_KEY).is_some(),
        linear_team_id: secrets.get(outputs::send::SECRET_LINEAR_TEAM).is_some(),
    }
}

#[tauri::command]
pub fn set_output_destination(name: String, value: String) -> Result<(), String> {
    let key = match name.as_str() {
        outputs::send::SECRET_SLACK_WEBHOOK => outputs::send::SECRET_SLACK_WEBHOOK,
        outputs::send::SECRET_LINEAR_KEY => outputs::send::SECRET_LINEAR_KEY,
        outputs::send::SECRET_LINEAR_TEAM => outputs::send::SECRET_LINEAR_TEAM,
        _ => return Err("That destination setting is not supported.".to_string()),
    };
    let value = value.trim();
    let secrets = outputs::send::KeychainSecrets;
    if value.is_empty() {
        return secrets.delete(key);
    }
    if key == outputs::send::SECRET_SLACK_WEBHOOK {
        outputs::send::parse_webhook(value)?;
    }
    if value.len() > 2_000 {
        return Err("That destination setting is too long.".to_string());
    }
    secrets.set(key, value)
}

#[tauri::command]
pub async fn propose_daily_output_send(
    state: State<'_, Arc<AppState>>,
    id: String,
    tool: String,
    recipient: Option<String>,
) -> Result<outputs::tools::ApprovalCard, String> {
    let entry = document(&state, &id).await?;
    let secrets = outputs::send::KeychainSecrets;
    let proposal = proposal_for(&entry, &tool, recipient.as_deref(), &secrets)?;
    let kill_switch = state.config.read().actions_kill_switch;
    outputs::checked::admit(&state, &entry, || {
        let card = outputs::state::approvals()
            .propose(proposal, kill_switch, chrono::Utc::now().timestamp_millis())
            .map_err(|e| e.message())?;
        let mut bindings = approval_docs().lock();
        let now = chrono::Utc::now().timestamp_millis();
        bindings.retain(|_, (_, expires)| *expires > now);
        if bindings.len() >= 128 {
            if let Some(oldest) = bindings
                .iter()
                .min_by_key(|(_, (_, expires))| *expires)
                .map(|(key, _)| key.clone())
            {
                bindings.remove(&oldest);
            }
        }
        bindings.insert(card.approval_id.clone(), (id, card.expires_at_ms));
        Ok(card)
    })
    .await?
}

#[tauri::command]
pub async fn resolve_daily_output_send(
    state: State<'_, Arc<AppState>>,
    approval_id: String,
    approved: bool,
) -> Result<Option<outputs::send::SendReceipt>, String> {
    let (doc_id, expires) = approval_docs()
        .lock()
        .remove(&approval_id)
        .ok_or("That approval is no longer available. Generate it again.")?;
    if expires <= chrono::Utc::now().timestamp_millis() {
        return Err("That approval expired. Generate it again.".into());
    }
    if approved {
        document(&state, &doc_id).await?;
    }
    let kill_switch = state.config.read().actions_kill_switch;
    let resolved = outputs::state::approvals().resolve(
        &approval_id,
        approved,
        kill_switch,
        chrono::Utc::now().timestamp_millis(),
    );
    let send = match resolved {
        Ok(send) => send,
        Err(outputs::tools::Refusal::Declined) => return Ok(None),
        Err(reason) => return Err(reason.message()),
    };
    let entry = document(&state, &doc_id).await?;
    let owned = state.inner().clone();
    let job = outputs::checked::admit(&state, &entry, || {
        tokio::spawn(run_checked_send(
            owned,
            doc_id,
            send,
            |_| true,
            |send| async move { perform_send(&send).await },
        ))
    })
    .await?;
    Ok(Some(job.await.map_err(|_| {
        "The send stopped unexpectedly.".to_string()
    })??))
}

/// A direct click may reuse a destination the person allowed after an earlier
/// successful approved send. Without a matching exact target this returns
/// None, so the caller shows the ordinary approval card.
#[tauri::command]
pub async fn send_daily_output_allowed(
    state: State<'_, Arc<AppState>>,
    id: String,
    tool: String,
    recipient: Option<String>,
) -> Result<Option<outputs::send::SendReceipt>, String> {
    let entry = document(&state, &id).await?;
    let secrets = outputs::send::KeychainSecrets;
    let proposal = proposal_for(&entry, &tool, recipient.as_deref(), &secrets)?;
    let kill_switch = state.config.read().actions_kill_switch;
    outputs::tools::gate(proposal.tool, kill_switch).map_err(|e| e.message())?;
    let Some(target) = proposal.target.as_deref() else {
        return Ok(None);
    };
    if !outputs::send::is_destination_allowed(&secrets, proposal.tool, target) {
        return Ok(None);
    }
    let send = outputs::tools::ApprovedSend {
        tool: proposal.tool.to_string(),
        title: proposal.title,
        body: proposal.body,
        target: proposal.target,
    };
    let owned = state.inner().clone();
    let job_id = id.clone();
    let job = outputs::checked::admit(&state, &entry, || {
        tokio::spawn(run_checked_send(
            owned,
            job_id,
            send,
            destination_still_allowed,
            |send| async move { perform_send(&send).await },
        ))
    })
    .await?;
    Ok(Some(job.await.map_err(|_| {
        "The send stopped unexpectedly.".to_string()
    })??))
}

#[tauri::command]
pub fn trust_output_destination(trust_id: String) -> Result<String, String> {
    let success =
        outputs::state::take_successful_send(&trust_id, chrono::Utc::now().timestamp_millis())
            .ok_or_else(|| "That send can no longer be used to allow a destination.".to_string())?;
    outputs::send::allow_destination(
        &outputs::send::KeychainSecrets,
        &success.tool,
        &success.destination,
        &success.target,
    )
}

#[tauri::command]
pub fn list_output_allowed_destinations() -> Vec<outputs::send::AllowedDestination> {
    outputs::send::list_allowed_destinations(&outputs::send::KeychainSecrets)
}

#[tauri::command]
pub fn forget_output_allowed_destination(key: String) -> Result<(), String> {
    outputs::send::forget_destination(&outputs::send::KeychainSecrets, &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(path: &std::path::Path) -> Arc<AppState> {
        let store = Arc::new(crate::storage::Store::new(path).unwrap());
        Arc::new(AppState::new(
            path.to_path_buf(),
            crate::config::Config::default(),
            store.clone(),
            Arc::new(crate::storage::StateStore::new(path).unwrap()),
            crate::graph::GraphStore::new(store),
            None,
        ))
    }
    async fn empty_doc(state: &AppState) -> String {
        let now = chrono::Utc::now().timestamp_millis();
        let entry = outputs::checked::prepare(
            state,
            OutputKind::Standup,
            now - 1000,
            now,
            state.privacy_policy.snapshot().unwrap(),
        )
        .await
        .unwrap();
        let id = entry.doc.id.clone();
        outputs::checked::remember(entry);
        id
    }

    #[test]
    fn slack_approval_uses_plain_text_for_the_exact_checked_doc() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let id = empty_doc(&state).await;
            let entry = outputs::checked::get(&id).unwrap();
            let secrets = outputs::send::MemorySecrets::default();
            secrets
                .set(
                    outputs::send::SECRET_SLACK_WEBHOOK,
                    "https://hooks.slack.com/services/synthetic",
                )
                .unwrap();
            let proposal =
                proposal_for(&entry, outputs::tools::TOOL_SLACK, None, &secrets).unwrap();
            assert_eq!(
                proposal.body,
                render_checked(&entry, OutputFormat::PlainText)
            );
            assert!(!proposal.body.starts_with('#'));
        });
    }
    fn fake_send() -> outputs::tools::ApprovedSend {
        outputs::tools::ApprovedSend {
            tool: outputs::tools::TOOL_MAIL.into(),
            title: "Synthetic".into(),
            body: "Synthetic".into(),
            target: Some("synthetic@example.invalid".into()),
        }
    }
    #[test]
    fn queued_send_rechecks_policy_kill_switch_and_allowlist_before_fake_dispatch() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let calls = Arc::new(AtomicUsize::new(0));
            for failure in ["policy", "kill", "allowlist", "none"] {
                state.config.write().actions_kill_switch = false;
                let id = empty_doc(&state).await;
                let guard = state.store.source_projection_guard().await;
                let allowed = Arc::new(AtomicBool::new(true));
                let permit = allowed.clone();
                let count = calls.clone();
                let job = tokio::spawn(run_checked_send(
                    state.clone(),
                    id,
                    fake_send(),
                    move |_| permit.load(Ordering::SeqCst),
                    move |_| async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        Ok(outputs::send::SendReceipt {
                            tool: "fake".into(),
                            destination: "fake".into(),
                            detail: "fake".into(),
                            trust_id: None,
                        })
                    },
                ));
                tokio::task::yield_now().await;
                match failure {
                    "policy" => {
                        let fence = state.begin_privacy_mutation();
                        fence.finish();
                    }
                    "kill" => state.config.write().actions_kill_switch = true,
                    "allowlist" => allowed.store(false, Ordering::SeqCst),
                    _ => (),
                }
                drop(guard);
                let result = job.await.unwrap();
                assert_eq!(result.is_ok(), failure == "none");
                assert_eq!(calls.load(Ordering::SeqCst), usize::from(failure == "none"));
            }
        });
    }
    #[test]
    fn queued_export_does_not_write_after_policy_invalidation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let id = empty_doc(&state).await;
            let guard = state.store.source_projection_guard().await;
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let job = tokio::spawn(run_checked_export(
                state.clone(),
                id,
                OutputFormat::Markdown,
                dir.path().join("fake.md"),
                move |_, _| {
                    count.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
                None,
                None,
            ));
            tokio::task::yield_now().await;
            let fence = state.begin_privacy_mutation();
            fence.finish();
            drop(guard);
            assert!(job.await.unwrap().is_err());
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        });
    }

    #[test]
    fn current_export_reaches_fake_writer_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let id = empty_doc(&state).await;
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let result = run_checked_export(
                state,
                id,
                OutputFormat::Markdown,
                dir.path().join("fake.md"),
                move |_, _| {
                    count.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
                None,
                None,
            )
            .await;
            assert!(result.is_ok());
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn dispatch_refuses_policy_change_during_allowlist_read() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let id = empty_doc(&state).await;
            let changed = state.clone();
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let result = run_checked_send(
                state.clone(),
                id,
                fake_send(),
                move |_| {
                    let fence = changed.begin_privacy_mutation();
                    fence.finish();
                    true
                },
                move |_| async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    Ok(outputs::send::SendReceipt {
                        tool: "fake".into(),
                        destination: "fake".into(),
                        detail: "fake".into(),
                        trust_id: None,
                    })
                },
            )
            .await;
            assert!(result.is_err());
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        });
    }

    #[test]
    fn queued_blocking_export_rechecks_stamp_before_fake_write() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let id = empty_doc(&state).await;
            let (held_tx, held_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let (queued_tx, queued_rx) = tokio::sync::oneshot::channel();
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let before = Box::new(move || {
                tokio::task::spawn_blocking(move || {
                    let _ = held_tx.send(());
                    let _ = release_rx.recv_timeout(std::time::Duration::from_secs(10));
                });
                held_rx
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
            });
            let job = tokio::spawn(run_checked_export(
                state.clone(),
                id,
                OutputFormat::Markdown,
                dir.path().join("fake.md"),
                move |_, _| {
                    count.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
                Some(before),
                Some(queued_tx),
            ));
            tokio::time::timeout(std::time::Duration::from_secs(10), queued_rx)
                .await
                .unwrap()
                .unwrap();
            let fence = state.begin_privacy_mutation();
            fence.finish();
            release_tx.send(()).unwrap();
            assert!(job.await.unwrap().is_err());
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        });
    }

    #[test]
    fn output_range_is_bounded_and_ordered() {
        const DAY: i64 = 86_400_000;
        assert!(validate_range(0, DAY).is_ok());
        assert!(validate_range(0, 31 * DAY).is_ok());
        assert!(validate_range(-1, DAY).is_err());
        assert!(validate_range(DAY, DAY).is_err());
        assert!(validate_range(DAY, 0).is_err());
        assert!(validate_range(0, 32 * DAY).is_err());
    }
}
