//! Scheduling preference updates share the config writer, without privacy epochs.
use crate::{config::Config, AppState};

pub(crate) fn set_enabled_with_save(
    state: &AppState,
    enabled: bool,
    save: impl FnOnce(&Config) -> Result<(), String>,
) -> Result<(), String> {
    let mut current = state.config.write();
    if current.memory_review_enabled == enabled {
        return Ok(());
    }
    let mut next = current.clone();
    next.memory_review_enabled = enabled;
    save(&next)?;
    *current = next;
    if !enabled {
        state.pending_memory_reviews.cancel_active();
    }
    Ok(())
}

#[derive(Debug, Default, serde::Serialize)]
pub struct RetryReviewSummary {
    pub reset: usize,
    pub processed: usize,
    pub deferred: bool,
}

/// Explicit retries are allowed with background review Off, but never bypass
/// current privacy, pause, battery/CPU or model contention checks.
pub async fn retry_failed_reviews(state: &AppState) -> Result<RetryReviewSummary, String> {
    use super::{daily, jobs, pipeline, InferenceReviewProvider, MemoryReviewJob};
    use std::sync::atomic::Ordering;
    let mut summary = RetryReviewSummary::default();
    crate::system_resources::prepare_review_resources(state, true).await;
    if !daily::daily_pipeline_gate_open(state) || state.inference.read().is_none() {
        summary.deferred = true;
        return Ok(summary);
    }
    let now = chrono::Utc::now().timestamp_millis();
    let cursor = state
        .pending_memory_reviews
        .scan_offset
        .load(Ordering::Relaxed);
    let rows = state
        .store
        .scan_review_rows(i64::MIN, now, cursor, 64)
        .await
        .map_err(|e| e.to_string())?;
    state.pending_memory_reviews.scan_offset.store(
        if rows.len() < 64 {
            0
        } else {
            cursor.saturating_add(rows.len())
        },
        Ordering::Relaxed,
    );
    let stamp = state.privacy_policy.snapshot()?;
    let inputs = super::source::resolve_page(state, &rows, &stamp, now).await?;
    let started = std::time::Instant::now();
    for row in rows {
        if !inputs.contains_key(&row.id) {
            continue;
        }
        if !crate::context_runtime::retrieve::memory_is_permitted(
            &row,
            &state.config.read().blocklist,
        ) {
            continue;
        }
        if !jobs::read_work(&row).is_some_and(|work| {
            matches!(
                work.state,
                jobs::WorkState::Retry | jobs::WorkState::Quarantined
            )
        }) {
            continue;
        }
        if summary.processed >= 8
            || started.elapsed().as_secs() >= 120
            || !daily::daily_pipeline_gate_open(state)
        {
            summary.deferred = true;
            break;
        }
        let Ok(_guard) = state.model_pipeline_lock.try_lock() else {
            summary.deferred = true;
            break;
        };
        let Some(engine) = state.inference.read().clone() else {
            summary.deferred = true;
            break;
        };
        let embedder = crate::ipc::commands::common::shared_embedder()?;
        if !jobs::reset_for_retry(&state.store, &row).await? {
            continue;
        }
        summary.reset += 1;
        let provider = InferenceReviewProvider::new(engine);
        let job = MemoryReviewJob {
            memory_id: row.id,
            day_bucket: row.day_bucket,
            enqueued_at_ms: now,
        };
        let outcome = pipeline::review_one_memory_for_state(
            state,
            &state.store,
            &provider,
            Some(embedder),
            &job,
            chrono::Utc::now().timestamp_millis(),
            pipeline::ReviewWriteMode::ReviewedDaily,
        )
        .await?;
        if !matches!(outcome, pipeline::MemoryReviewOutcome::Skipped { ref reason, .. } if reason != "no_content_change")
        {
            summary.processed += 1;
        }
    }
    Ok(summary)
}
