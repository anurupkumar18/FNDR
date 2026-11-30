//! Daily memory-review batch driver (Subagent 11).
//!
//! Iterates a calendar day's `MemoryRecord`s and runs the same per-memory
//! review pipeline as the post-capture worker — but writes the success status
//! as `reviewed_daily` and supports a dry-run that computes patches without
//! mutating LanceDB. The driver always uses the local model: the
//! [`ReviewProvider`] is supplied by the caller, and the scheduler defers
//! whenever inference isn't loaded or the system-pressure gate is closed.
//!
//! ## Scheduling
//! [`spawn_daily_scheduler`] runs in the background and checks once per hour
//! whether the previous calendar day still has unreviewed memories. It will
//! only run when `allows_memory_review_worker` returns true, so it inherits
//! the pause / inference / pressure gating used by the per-capture worker.
//! Each successful run records the date so the next tick is a no-op until
//! tomorrow.
//!
//! ## Dry run
//! When `dry_run = true`, the driver runs each memory through validation +
//! the narration filter and counts how many records *would have changed*
//! (`would_change`), but never calls `replace_memory_preserving_chunks`.

use crate::embedding::Embedder;
use crate::memory_review::pipeline::{
    review_one_memory_for_state, MemoryReviewOutcome, ReviewError, ReviewWriteMode,
};
use crate::storage::Store;
use crate::AppState;
use chrono::{Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use super::allows_memory_review_worker;
use super::queue::MemoryReviewJob;
#[cfg(test)]
use super::STATUS_REVIEWED_DAILY;

/// Pressure gate for the daily-review *pipeline*. This is a strict subset of
/// [`allows_memory_review_worker`] — it deliberately omits the
/// "inference engine loaded" check because the pipeline takes a
/// `ReviewProvider` by reference; the caller has already chosen which provider
/// to use, and unit tests legitimately drive the pipeline with a deterministic
/// stub.
///
/// Under `cfg(test)` the system-pressure check (`pmset -g batt` / CPU load) is
/// skipped so the test outcome doesn't depend on the host's instantaneous
/// battery / load state. Production builds always go through the full
/// `allows_graph_idle_commit` heuristic.
pub(crate) fn daily_pipeline_gate_open(state: &AppState) -> bool {
    if state.is_paused.load(Ordering::Relaxed)
        || state.is_incognito.load(Ordering::SeqCst)
        || state.privacy_policy.snapshot().is_err()
    {
        return false;
    }
    #[cfg(test)]
    {
        let _ = state;
        return true;
    }
    #[cfg(not(test))]
    crate::system_resources::review_denial(state, true).is_none()
}

/// Scheduler tick cadence. We only do real work at most once per calendar day,
/// but we poll hourly to catch the first idle window after midnight.
pub const DAILY_REVIEW_TICK_INTERVAL: Duration = Duration::from_secs(60);

/// Per-memory result for a daily-review batch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DailyReviewOutcome {
    /// The patch was applied (or in dry-run, would have applied).
    Changed { memory_id: String },
    /// The reviewer ran but its output was rejected by validation — the
    /// original record was preserved.
    InvalidPatch { memory_id: String, reason: String },
    /// The reviewer call itself failed (e.g. LLM unavailable mid-batch).
    ProviderFailure { memory_id: String, reason: String },
    /// The record had already been reviewed at or after the batch's window —
    /// skipped to avoid wasting an LLM call.
    AlreadyReviewed { memory_id: String },
}

/// Aggregate stats returned by [`run_daily_memory_review`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DailyReviewSummary {
    /// "YYYY-MM-DD" the run targeted.
    pub day: String,
    /// `[start_ms, end_ms]` the run scanned (inclusive of start, inclusive of end).
    pub start_ms: i64,
    pub end_ms: i64,
    /// Whether the run was a dry run. `true` means no rows were mutated.
    pub dry_run: bool,
    /// Number of records scanned in the day window.
    pub scanned: usize,
    /// Records the run actually patched (always 0 when `dry_run`).
    pub changed: usize,
    /// Records that would have been patched in a non-dry-run.
    pub would_change: usize,
    /// Records whose review surfaced an invalid patch (grounding / narration).
    pub failed: usize,
    /// Records skipped because the pressure gate closed mid-batch.
    pub skipped_pressure: usize,
    /// Records that were already `reviewed_daily` for this generation.
    pub skipped_already_reviewed: usize,
    /// Per-record outcomes, in scan order. Bounded so the IPC payload stays small.
    pub outcomes: Vec<DailyReviewOutcome>,
}

/// Cap on the number of per-record outcomes kept in the summary. The actual
/// pipeline still processes every memory in the window; this only bounds the
/// shape of the IPC payload.
const MAX_OUTCOMES_IN_SUMMARY: usize = 64;
const MAX_MANUAL_RECORDS: usize = 8;
const MAX_MANUAL_SECONDS: u64 = 120;

/// Run the daily review batch for `[start_ms, end_ms]`.
///
/// * `state` — used by the pressure gate. When [`allows_memory_review_worker`]
///   returns `false` mid-batch the remaining memories are counted as
///   `skipped_pressure` and the batch returns early.
/// * `mode` — `ReviewedDaily` for production, `DryRun` to skip persistence.
pub async fn run_daily_memory_review(
    state: &AppState,
    store: &Store,
    provider: &dyn super::pipeline::ReviewProvider,
    embedder: Option<&Embedder>,
    day: &str,
    start_ms: i64,
    end_ms: i64,
    now_ms: i64,
    dry_run: bool,
) -> Result<DailyReviewSummary, String> {
    crate::system_resources::prepare_review_resources(state, true).await;
    let records = store
        .scan_review_rows(start_ms, end_ms, 0, 64)
        .await
        .map_err(|err| err.to_string())?
        .into_iter()
        // Leaf rows are never review candidates.
        .filter(|record| {
            !record.is_leaf_row()
                && crate::context_runtime::retrieve::memory_is_permitted(
                    record,
                    &state.config.read().blocklist,
                )
        })
        .collect::<Vec<_>>();

    let scanned = records.len();
    let mut summary = DailyReviewSummary {
        day: day.to_string(),
        start_ms,
        end_ms,
        dry_run,
        scanned,
        changed: 0,
        would_change: 0,
        failed: 0,
        skipped_pressure: 0,
        skipped_already_reviewed: 0,
        outcomes: Vec::new(),
    };

    if scanned == 0 {
        return Ok(summary);
    }

    let mode = if dry_run {
        ReviewWriteMode::DryRun
    } else {
        ReviewWriteMode::ReviewedDaily
    };

    let stamp = state.privacy_policy.snapshot()?;
    let inputs = super::source::resolve_page(
        state,
        &records,
        &stamp,
        chrono::Utc::now().timestamp_millis(),
    )
    .await?;
    let started = std::time::Instant::now();
    let mut processed = 0;
    for (index, record) in records.into_iter().enumerate() {
        // Pressure / pause gate — re-checked on every iteration so a long
        // batch doesn't hog the system if conditions change. We use the
        // *pipeline* gate (no inference-availability check) because the
        // caller has already supplied a provider; the scheduler is the one
        // that enforces "inference engine must be loaded".
        if !daily_pipeline_gate_open(state)
            || processed >= MAX_MANUAL_RECORDS
            || started.elapsed() >= Duration::from_secs(MAX_MANUAL_SECONDS)
        {
            tracing::info!(
                target: "fndr::memory_review::daily",
                processed = summary.changed + summary.would_change + summary.failed,
                remaining = scanned
                    .saturating_sub(summary.changed + summary.would_change + summary.failed),
                "daily review deferred: pressure gate closed mid-batch"
            );
            summary.skipped_pressure = scanned.saturating_sub(index);
            return Ok(summary);
        }

        // Skip records already reviewed in this generation. The worker fast
        // path keeps the daily run lightweight on subsequent invocations.
        let Some(source) = inputs.get(&record.id) else {
            continue;
        };
        if !super::jobs::ready_for_source(&record, now_ms, source) {
            summary.skipped_already_reviewed += 1;
            push_outcome(
                &mut summary.outcomes,
                DailyReviewOutcome::AlreadyReviewed {
                    memory_id: record.id.clone(),
                },
            );
            continue;
        }

        let job = MemoryReviewJob {
            memory_id: record.id.clone(),
            day_bucket: record.day_bucket.clone(),
            enqueued_at_ms: now_ms,
        };

        // Yield the model between records; capture never waits behind a whole day.
        let Ok(guard) = state.model_pipeline_lock.try_lock() else {
            summary.skipped_pressure = scanned.saturating_sub(index);
            return Ok(summary);
        };
        processed += 1;
        let outcome =
            review_one_memory_for_state(state, store, provider, embedder, &job, now_ms, mode).await;
        drop(guard);
        tokio::task::yield_now().await;
        match outcome {
            Ok(MemoryReviewOutcome::Reviewed { memory_id, .. }) => {
                if dry_run {
                    summary.would_change += 1;
                } else {
                    summary.changed += 1;
                }
                push_outcome(
                    &mut summary.outcomes,
                    DailyReviewOutcome::Changed { memory_id },
                );
            }
            Ok(MemoryReviewOutcome::Failed { memory_id, reason }) => {
                summary.failed += 1;
                push_outcome(
                    &mut summary.outcomes,
                    daily_outcome_from_failure(memory_id, reason),
                );
            }
            Ok(MemoryReviewOutcome::Skipped { memory_id, reason }) => {
                tracing::debug!(
                    memory_id = %memory_id,
                    reason = %reason,
                    "daily review: skipped"
                );
            }
            Err(err) => {
                summary.failed += 1;
                push_outcome(
                    &mut summary.outcomes,
                    DailyReviewOutcome::ProviderFailure {
                        memory_id: record.id.clone(),
                        reason: err,
                    },
                );
            }
        }
    }

    Ok(summary)
}

fn push_outcome(out: &mut Vec<DailyReviewOutcome>, outcome: DailyReviewOutcome) {
    if out.len() < MAX_OUTCOMES_IN_SUMMARY {
        out.push(outcome);
    }
}

fn daily_outcome_from_failure(memory_id: String, reason: ReviewError) -> DailyReviewOutcome {
    match reason {
        ReviewError::ProviderError(reason) => {
            DailyReviewOutcome::ProviderFailure { memory_id, reason }
        }
        other => DailyReviewOutcome::InvalidPatch {
            memory_id,
            reason: other.label().to_string(),
        },
    }
}

/// Convert a "YYYY-MM-DD" string into `[start_ms, end_ms]` for the local
/// calendar day. Errors when the input doesn't parse; the IPC layer surfaces
/// the error verbatim. `end_ms` is the last millisecond of the day so the
/// range filter is inclusive on both ends.
pub fn parse_day_range_local(day: &str) -> Result<(i64, i64), String> {
    let parsed = NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d")
        .map_err(|err| format!("invalid date '{day}': {err}"))?;
    let start = Local
        .from_local_datetime(&parsed.and_hms_opt(0, 0, 0).expect("00:00:00 is valid"))
        .earliest()
        .ok_or_else(|| format!("could not localize {day} (DST gap?)"))?
        .timestamp_millis();
    let end_naive = parsed
        .and_hms_milli_opt(23, 59, 59, 999)
        .expect("23:59:59.999 is valid");
    let end = Local
        .from_local_datetime(&end_naive)
        .earliest()
        .ok_or_else(|| format!("could not localize {day} end (DST gap?)"))?
        .timestamp_millis();
    Ok((start, end))
}

/// Scan one bounded page across all retained days. Completed/no-op rows are
/// durable terminal work; a restart only repeats this cheap eligibility scan.
pub(crate) async fn scan_catch_up(state: &AppState, now_ms: i64) -> Result<usize, String> {
    crate::system_resources::prepare_review_resources(state, false).await;
    if !allows_memory_review_worker(state) {
        return Ok(0);
    }
    scan_catch_up_page(state, now_ms).await
}

async fn scan_catch_up_page(state: &AppState, now_ms: i64) -> Result<usize, String> {
    let cursor = state
        .pending_memory_reviews
        .scan_offset
        .load(Ordering::Relaxed);
    let rows = state
        .store
        .scan_review_rows(i64::MIN, now_ms, cursor, 64)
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
    let inputs =
        super::source::resolve_page(state, &rows, &stamp, chrono::Utc::now().timestamp_millis())
            .await?;
    let mut scan = super::queue::ScanStatus {
        at_ms: now_ms,
        ..Default::default()
    };
    let mut queued = 0;
    for row in rows {
        if !crate::context_runtime::retrieve::memory_is_permitted(
            &row,
            &state.config.read().blocklist,
        ) {
            continue;
        }
        if let Some(work) = super::jobs::read_work(&row) {
            match work.state {
                super::jobs::WorkState::Completed => scan.completed += 1,
                super::jobs::WorkState::NoChange => scan.unchanged += 1,
                super::jobs::WorkState::Retry => scan.retry += 1,
                super::jobs::WorkState::Quarantined => scan.quarantined += 1,
                super::jobs::WorkState::Running => scan.pending += 1,
            }
        } else if super::should_enqueue_review(&row) {
            scan.pending += 1;
        }
        if inputs
            .get(&row.id)
            .is_some_and(|source| super::jobs::ready_for_source(&row, now_ms, source))
        {
            queued += usize::from(state.pending_memory_reviews.enqueue(MemoryReviewJob {
                memory_id: row.id,
                day_bucket: row.day_bucket,
                enqueued_at_ms: now_ms,
            }));
        }
    }
    *state.pending_memory_reviews.scan.lock() = scan;
    Ok(queued)
}

/// No host wake jobs. Missed ticks are skipped when the machine resumes.
pub fn spawn_daily_scheduler(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        let mut ticker = tokio::time::interval(DAILY_REVIEW_TICK_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(error) = scan_catch_up(&state, chrono::Utc::now().timestamp_millis()).await {
                tracing::warn!(%error, "memory review catch-up scan failed");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::graph::GraphStore;
    use crate::memory_review::pipeline::{ReviewInput, ReviewedMemory};
    use crate::storage::{MemoryRecord, StateStore};
    use crate::AppState;
    use futures::future::{BoxFuture, FutureExt};
    use std::sync::Arc;

    struct StubProvider {
        result: Result<ReviewedMemory, String>,
    }

    impl super::super::pipeline::ReviewProvider for StubProvider {
        fn review<'a>(
            &'a self,
            _input: &'a ReviewInput,
        ) -> BoxFuture<'a, Result<ReviewedMemory, String>> {
            let r = self.result.clone();
            async move { r }.boxed()
        }
    }

    async fn build_state_with_store() -> (Arc<AppState>, Arc<Store>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();
        std::mem::forget(dir);
        let store_path = path.clone();
        let store =
            tokio::task::spawn_blocking(move || Arc::new(Store::new(&store_path).expect("store")))
                .await
                .expect("spawn store");
        let state_store_path = path.clone();
        let state_store = tokio::task::spawn_blocking(move || {
            Arc::new(StateStore::new(&state_store_path).expect("state store"))
        })
        .await
        .expect("spawn state store");
        let graph = GraphStore::new(store.clone());
        let state = Arc::new(AppState::new(
            path,
            Config::default(),
            store.clone(),
            state_store,
            graph,
            None,
        ));
        (state, store)
    }

    fn record(id: &str, ts_ms: i64) -> MemoryRecord {
        let mut r = MemoryRecord::default();
        r.id = id.to_string();
        r.timestamp = ts_ms;
        r.day_bucket = chrono::Local
            .timestamp_millis_opt(ts_ms)
            .single()
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        r.app_name = "Chrome".to_string();
        r.window_title = format!("Window for {id}");
        r.clean_text = format!("Captured page for {id} — design discussion.");
        r.snippet = format!("Captured {id}");
        r.display_summary = format!("Original summary for {id}");
        r.memory_context = format!("Original memory context for {id}");
        r.enrichment_status = super::super::STATUS_PENDING.to_string();
        r.embedding = vec![0.0; 384];
        r.image_embedding = vec![0.0; 768];
        r.snippet_embedding = vec![0.0; 384];
        r.support_embedding = vec![0.0; 384];
        super::super::source::seed_test_source(&mut r);
        r
    }

    #[tokio::test]
    async fn dry_run_does_not_mutate_rows() {
        let (state, store) = build_state_with_store().await;

        let day_start = parse_day_range_local("2026-05-20").unwrap().0;
        let r1 = record("mem-dry-1", day_start + 60_000);
        let r2 = record("mem-dry-2", day_start + 120_000);
        store
            .add_batch_preserving_ids(&[r1.clone(), r2.clone()])
            .await
            .unwrap();

        let provider = StubProvider {
            result: Ok(ReviewedMemory {
                memory_context: "Reviewed and synthesized the design notes.".to_string(),
                display_summary: "Synthesized design notes".to_string(),
                ..ReviewedMemory::default()
            }),
        };
        let (start_ms, end_ms) = parse_day_range_local("2026-05-20").unwrap();
        let summary = run_daily_memory_review(
            &state,
            &store,
            &provider,
            None,
            "2026-05-20",
            start_ms,
            end_ms,
            chrono::Utc::now().timestamp_millis(),
            true, // dry_run
        )
        .await
        .unwrap();

        assert!(summary.dry_run);
        assert_eq!(summary.scanned, 2);
        assert_eq!(summary.changed, 0);
        assert_eq!(summary.would_change, 2);
        assert_eq!(summary.failed, 0);

        // No row mutated by a dry run.
        let written = store.get_memory_by_id("mem-dry-1").await.unwrap().unwrap();
        assert_eq!(
            written.memory_context,
            "Original memory context for mem-dry-1"
        );
        assert_eq!(written.display_summary, "Original summary for mem-dry-1");
        assert_eq!(written.enrichment_status, super::super::STATUS_PENDING);
        assert_eq!(written.reviewer_generation, 0);
    }

    #[tokio::test]
    async fn non_dry_run_applies_reviewed_daily_status() {
        let (state, store) = build_state_with_store().await;

        let day_start = parse_day_range_local("2026-05-20").unwrap().0;
        let r1 = record("mem-real-1", day_start + 60_000);
        store.add_batch_preserving_ids(&[r1.clone()]).await.unwrap();

        let provider = StubProvider {
            result: Ok(ReviewedMemory {
                memory_context: "Reviewed and synthesized the design notes.".to_string(),
                display_summary: "Synthesized design notes".to_string(),
                ..ReviewedMemory::default()
            }),
        };
        let (start_ms, end_ms) = parse_day_range_local("2026-05-20").unwrap();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let summary = run_daily_memory_review(
            &state,
            &store,
            &provider,
            None,
            "2026-05-20",
            start_ms,
            end_ms,
            now_ms,
            false,
        )
        .await
        .unwrap();

        assert!(!summary.dry_run);
        assert_eq!(summary.scanned, 1);
        assert_eq!(summary.changed, 1);
        assert_eq!(summary.would_change, 0);

        let written = store.get_memory_by_id("mem-real-1").await.unwrap().unwrap();
        assert_eq!(written.enrichment_status, STATUS_REVIEWED_DAILY);
        assert_eq!(written.reviewer_generation, 1);
        assert_eq!(
            written.synthesis_branch,
            super::super::SYNTHESIS_BRANCH_REVIEWED_DAILY
        );
        assert!(written.memory_context.contains("design"));
        assert!(written.reviewed_at_ms >= now_ms);
    }

    #[tokio::test]
    async fn daily_review_never_sends_an_agent_note_to_the_model() {
        let (state, store) = build_state_with_store().await;
        let day_start = parse_day_range_local("2026-05-20").unwrap().0;
        let mut note = record("note-1", day_start + 60_000);
        note.source_type = crate::storage::AGENT_NOTE_SOURCE_TYPE.to_string();
        store.add_batch_preserving_ids(&[note]).await.unwrap();

        let provider = StubProvider {
            result: Ok(ReviewedMemory {
                memory_context: "Rewritten by the model.".to_string(),
                display_summary: "Rewritten".to_string(),
                ..ReviewedMemory::default()
            }),
        };
        let (start_ms, end_ms) = parse_day_range_local("2026-05-20").unwrap();
        let summary = run_daily_memory_review(
            &state,
            &store,
            &provider,
            None,
            "2026-05-20",
            start_ms,
            end_ms,
            chrono::Utc::now().timestamp_millis(),
            false,
        )
        .await
        .unwrap();

        assert_eq!(summary.scanned, 0);
        assert_eq!(summary.changed, 0);
        let stored = store.get_memory_by_id("note-1").await.unwrap().unwrap();
        assert_eq!(stored.memory_context, "Original memory context for note-1");
        assert_eq!(stored.reviewer_generation, 0);
    }

    #[tokio::test]
    async fn pressure_gate_defers_remaining_batch() {
        let (state, store) = build_state_with_store().await;
        // Pause first so the gate is closed; populate a day so we exercise
        // the "skipped_pressure == scanned" early-return path.
        state.pause();

        let day_start = parse_day_range_local("2026-05-20").unwrap().0;
        let r = record("mem-pressure", day_start + 60_000);
        store.add_batch_preserving_ids(&[r.clone()]).await.unwrap();

        let provider = StubProvider {
            result: Ok(ReviewedMemory {
                memory_context: "Would have been reviewed.".to_string(),
                display_summary: "Pending".to_string(),
                ..ReviewedMemory::default()
            }),
        };
        let (start_ms, end_ms) = parse_day_range_local("2026-05-20").unwrap();
        let summary = run_daily_memory_review(
            &state,
            &store,
            &provider,
            None,
            "2026-05-20",
            start_ms,
            end_ms,
            chrono::Utc::now().timestamp_millis(),
            false,
        )
        .await
        .unwrap();

        assert_eq!(summary.skipped_pressure, 1);
        assert_eq!(summary.changed, 0);

        // Original row untouched.
        let written = store
            .get_memory_by_id("mem-pressure")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(written.enrichment_status, super::super::STATUS_PENDING);
        assert_eq!(written.reviewer_generation, 0);
    }

    #[tokio::test]
    async fn invalid_patch_preserves_original() {
        let (state, store) = build_state_with_store().await;

        let day_start = parse_day_range_local("2026-05-20").unwrap().0;
        let r1 = record("mem-bad-1", day_start + 60_000);
        store.add_batch_preserving_ids(&[r1.clone()]).await.unwrap();

        // Patch that injects an ungrounded URL — must trip
        // `GroundingViolation` and preserve the original row.
        let provider = StubProvider {
            result: Ok(ReviewedMemory {
                memory_context: "Reviewed https://hallucinated.example/path".to_string(),
                display_summary: "Hallucinated content".to_string(),
                ..ReviewedMemory::default()
            }),
        };
        let (start_ms, end_ms) = parse_day_range_local("2026-05-20").unwrap();
        let summary = run_daily_memory_review(
            &state,
            &store,
            &provider,
            None,
            "2026-05-20",
            start_ms,
            end_ms,
            chrono::Utc::now().timestamp_millis(),
            false,
        )
        .await
        .unwrap();

        assert_eq!(summary.failed, 1);
        assert_eq!(summary.changed, 0);

        let written = store.get_memory_by_id("mem-bad-1").await.unwrap().unwrap();
        // mark_failed sets review_failed; original content stays intact.
        assert_eq!(
            written.enrichment_status,
            super::super::STATUS_REVIEW_FAILED
        );
        assert_eq!(
            written.memory_context,
            "Original memory context for mem-bad-1"
        );
        assert_eq!(written.display_summary, "Original summary for mem-bad-1");
        assert_eq!(written.reviewer_generation, 0);

        // The outcome surface labels the failure as an invalid patch so the
        // UI can distinguish grounding violations from transient LLM failures.
        match summary.outcomes.first() {
            Some(DailyReviewOutcome::InvalidPatch { memory_id, reason }) => {
                assert_eq!(memory_id, "mem-bad-1");
                assert_eq!(reason, "grounding_violation");
            }
            other => panic!("expected InvalidPatch outcome, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn already_reviewed_records_are_skipped_in_same_generation() {
        let (state, store) = build_state_with_store().await;

        let day_start = parse_day_range_local("2026-05-20").unwrap().0;
        let mut r1 = record("mem-already", day_start + 60_000);
        r1.enrichment_status = STATUS_REVIEWED_DAILY.to_string();
        r1.reviewed_at_ms = day_start + 100_000;
        r1.reviewer_generation = 1;
        store.add_batch_preserving_ids(&[r1.clone()]).await.unwrap();
        let loaded = store.get_memory_by_id(&r1.id).await.unwrap().unwrap();
        let claimed = super::super::jobs::try_claim(&store, &loaded, day_start)
            .await
            .unwrap()
            .unwrap();
        super::super::jobs::finish_claim(
            &store,
            &claimed,
            claimed.clone(),
            super::super::jobs::WorkOutcome::NoChange,
            day_start + 1,
        )
        .await
        .unwrap();

        let provider = StubProvider {
            result: Ok(ReviewedMemory {
                memory_context: "Should never run.".to_string(),
                display_summary: "Should never run".to_string(),
                ..ReviewedMemory::default()
            }),
        };
        let (start_ms, end_ms) = parse_day_range_local("2026-05-20").unwrap();
        let summary = run_daily_memory_review(
            &state,
            &store,
            &provider,
            None,
            "2026-05-20",
            start_ms,
            end_ms,
            chrono::Utc::now().timestamp_millis(),
            false,
        )
        .await
        .unwrap();

        assert_eq!(summary.skipped_already_reviewed, 1);
        assert_eq!(summary.changed, 0);
        assert_eq!(summary.failed, 0);
    }

    #[tokio::test]
    async fn catchup_reads_bounded_pages_including_older_days_and_skips_paused_gate() {
        let (state, store) = build_state_with_store().await;
        let rows: Vec<_> = (0..70)
            .map(|i| record(&format!("old-{i}"), 1000 + i * 86_400_000))
            .collect();
        store.add_batch_preserving_ids(&rows).await.unwrap();
        assert_eq!(scan_catch_up_page(&state, i64::MAX).await.unwrap(), 64);
        assert_eq!(state.pending_memory_reviews.len(), 64);
        assert_eq!(scan_catch_up_page(&state, i64::MAX).await.unwrap(), 6);
        assert_eq!(state.pending_memory_reviews.len(), 70);
        assert_eq!(
            state
                .pending_memory_reviews
                .scan_offset
                .load(Ordering::Relaxed),
            0
        );
        state.pause();
        let at = state.pending_memory_reviews.scan.lock().at_ms;
        assert_eq!(scan_catch_up(&state, 42).await.unwrap(), 0);
        assert_eq!(state.pending_memory_reviews.scan.lock().at_ms, at);
    }

    #[test]
    fn parse_day_range_local_round_trips_well_formed_dates() {
        let (start, end) = parse_day_range_local("2026-05-20").unwrap();
        assert!(end > start);
        assert!(end - start >= 23 * 3600 * 1000);
    }

    #[test]
    fn parse_day_range_local_rejects_malformed_input() {
        assert!(parse_day_range_local("not-a-date").is_err());
        assert!(parse_day_range_local("2026/05/20").is_err());
    }
}
