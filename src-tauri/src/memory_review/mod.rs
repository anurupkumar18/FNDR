//! Subagent 9 — post-capture **Memory Review Worker**.
//!
//! Capture writes a fresh `MemoryRecord` to LanceDB with
//! `enrichment_status = "pending"` and a (de-duplicated) `MemoryReviewJob`
//! enqueued on `AppState`. A background worker — pressure-gated and
//! serialized through `AppState::model_pipeline_lock` — drains one job at a
//! time, asks the local inference engine to **review** the record against its
//! bounded retained host quotes or currently permitted verbatim text. Prior
//! generated descriptions are not sent as evidence. It checks structural tokens
//! against the retained source and applies the
//! narration filter, regenerates `display_summary`, re-derives the insight
//! columns, recomputes the embedding_text, and writes the upgraded record
//! back.
//!
//! On success the record carries:
//! - `enrichment_status = "reviewed_local"`
//! - `reviewed_at_ms = now`
//! - `reviewer_generation += 1`
//! - `synthesis_branch = "reviewed_local"`
//!
//! On failure the original record content is preserved and the row is marked
//! `enrichment_status = "review_failed"` with the reason logged.
//!
//! The module is structured so an `InferenceEngine`-backed provider plugs in
//! for production while tests can substitute a deterministic stub via the
//! `ReviewProvider` trait — no real LLM, no cloud, no network.

mod backfill;
mod daily;
mod inference_provider;
mod jobs;
mod pipeline;
mod queue;
mod repair_truncated;
pub(crate) mod settings;
pub(crate) mod source;
mod worker;

pub use backfill::{backfill_memory_review_in_range, BackfillReviewSummary};
pub use daily::{
    parse_day_range_local, run_daily_memory_review, spawn_daily_scheduler, DailyReviewOutcome,
    DailyReviewSummary, DAILY_REVIEW_TICK_INTERVAL,
};
pub use inference_provider::InferenceReviewProvider;
pub(crate) use pipeline::{
    append_review_history, append_review_history_from_source, derive_source_insight,
    refresh_review_vectors,
};
pub use pipeline::{
    review_one_memory, review_one_memory_with_mode, MemoryReviewOutcome, ReviewError, ReviewInput,
    ReviewProvider, ReviewWriteMode, ReviewedMemory, SameDayCandidate,
};
pub use queue::{MemoryReviewJob, MemoryReviewQueue};
pub use repair_truncated::{
    relabel_activity, repair_record, repair_truncated_summaries, reword_narration, RepairExample,
    RepairSummary,
};
pub use settings::RetryReviewSummary;
pub use worker::{
    spawn as spawn_worker, status as worker_status, tick_once, DeferReason,
    MemoryReviewWorkerStatus, TickOutcome,
};

use crate::AppState;
use std::sync::atomic::Ordering;

/// Withhold unverified prior descriptions from public raw evidence views.
pub(crate) fn redact_review_history(raw: &str) -> Option<serde_json::Value> {
    let mut value: serde_json::Value = serde_json::from_str(raw).ok()?;
    value.as_object_mut()?.remove("review_history");
    Some(value)
}

#[cfg(test)]
mod history_redaction_tests {
    #[test]
    fn malformed_or_non_object_raw_never_falls_back() {
        assert!(super::redact_review_history(r#"{"review_history":"PRIVATE""#).is_none());
        assert!(super::redact_review_history(r#""PRIVATE""#).is_none());
        let value =
            super::redact_review_history(r#"{"current":"visible","review_history":["PRIVATE"]}"#)
                .unwrap();
        assert_eq!(value["current"], "visible");
        assert!(value.get("review_history").is_none());
    }
}

/// Lifecycle status strings. Persisted in `MemoryRecord::enrichment_status`.
pub const STATUS_PENDING: &str = "pending";
pub const STATUS_PENDING_VISUAL_SEMANTICS: &str = "pending_visual_semantics";
pub const STATUS_REVIEWED_LOCAL: &str = "reviewed_local";
pub const STATUS_REVIEWED_DAILY: &str = "reviewed_daily";
pub const STATUS_REVIEW_FAILED: &str = "review_failed";

/// `synthesis_branch` written by a successful local review pass.
pub const SYNTHESIS_BRANCH_REVIEWED_LOCAL: &str = "reviewed_local";
/// `synthesis_branch` written by a successful daily-batch review.
pub const SYNTHESIS_BRANCH_REVIEWED_DAILY: &str = "reviewed_daily";

/// Maximum same-day candidate titles surfaced to the reviewer. Keeps the
/// prompt bounded and the candidate set scannable for the LLM.
pub const MAX_SAME_DAY_CANDIDATES: usize = 12;

/// Cap on `related_memory_ids` returned by a single review pass. Anything
/// beyond this is dropped before write-back.
pub const MAX_RELATED_MEMORY_IDS: usize = 3;

/// Pressure gate for the memory_review worker. Composes the existing battery /
/// CPU / pause gates with an inference-engine availability check so the
/// worker is a no-op until the local model is loaded. The worker also defers
/// when the model pipeline lock is already held by capture or by an explicit
/// IPC call.
pub fn allows_memory_review_worker(state: &AppState) -> bool {
    if !state.config.read().memory_review_enabled
        || state.is_paused.load(Ordering::Relaxed)
        || state.is_incognito.load(Ordering::SeqCst)
        || state.privacy_policy.snapshot().is_err()
    {
        return false;
    }
    if state.inference.read().is_none() {
        return false;
    }
    crate::system_resources::review_denial(state, false).is_none()
}

/// Return why a record should not enter the LLM review queue.
///
/// Visual fallback rows with only a CLIP image vector and no OCR/VLM
/// narration are still useful evidence, but they are not reviewable by the
/// text reviewer. Sending them through the reviewer turns an expected
/// low-evidence condition into a scary `review_failed` lifecycle state.
pub fn review_skip_reason(record: &crate::storage::MemoryRecord) -> Option<&'static str> {
    // A leaf row never sits in a prompt whose output writes to memory.
    if record.is_agent_note() {
        return Some("agent_note");
    }
    if record.is_import() {
        return Some("import");
    }
    if crate::memory_quality::is_visual_semantics_failed_record(record) {
        return Some("visual_semantics_failed");
    }
    if crate::memory_quality::is_visual_metadata_fallback_record(record) {
        return Some("visual_metadata_fallback");
    }
    if crate::memory_quality::is_low_evidence_visual_fallback_record(record) {
        return Some("low_evidence_visual_fallback");
    }
    None
}

pub fn should_enqueue_review(record: &crate::storage::MemoryRecord) -> bool {
    !record.id.trim().is_empty() && review_skip_reason(record).is_none()
}
