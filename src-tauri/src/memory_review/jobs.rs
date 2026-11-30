//! Durable review claims live in the same row as their output.

use crate::storage::{MemoryRecord, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(crate) const PIPELINE_VERSION: &str = "retained_source_review_v5";
pub(crate) const LEASE_MS: i64 = 10 * 60 * 1000;
pub(crate) const MAX_ATTEMPTS: u8 = 3;
pub(crate) const MAX_BACKOFF_MS: i64 = 30 * 60 * 1000;
const KEY: &str = "review_work";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkState {
    Running,
    Completed,
    NoChange,
    Retry,
    Quarantined,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ReviewWork {
    pub format_version: u32,
    pub pipeline_version: String,
    pub input_fingerprint: String,
    #[serde(default)]
    pub source_digest: String,
    pub claim_id: String,
    pub state: WorkState,
    pub attempts: u8,
    pub lease_until_ms: i64,
    pub next_attempt_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy)]
pub(crate) enum WorkOutcome {
    Completed,
    NoChange,
    Failed,
    Cancelled,
    Quarantined,
}

fn raw_object(raw: &str) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(value) if value.is_object() => value,
        _ if raw.trim().is_empty() => json!({}),
        _ => json!({"legacy_raw_evidence": raw}),
    }
}

pub(crate) fn input_fingerprint(record: &MemoryRecord) -> String {
    let mut source = raw_object(&record.raw_evidence);
    for key in [KEY, "review_history", "embedding_manifest"] {
        source.as_object_mut().unwrap().remove(key);
    }
    let input = json!({"id": record.id, "timestamp": record.timestamp,
        "app": record.app_name, "bundle_id": record.bundle_id, "title": record.window_title,
        "url": record.url, "source_type": record.source_type,
        "source_evidence": source});
    format!("{:x}", Sha256::digest(input.to_string().as_bytes()))
}

pub(crate) fn read_work(record: &MemoryRecord) -> Option<ReviewWork> {
    serde_json::from_value(raw_object(&record.raw_evidence).get(KEY)?.clone()).ok()
}

fn write_work(record: &mut MemoryRecord, work: &ReviewWork) {
    let mut raw = raw_object(&record.raw_evidence);
    raw[KEY] = json!(work);
    record.raw_evidence = raw.to_string();
}

fn source_fingerprint(record: &MemoryRecord, digest: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{}:{digest}", input_fingerprint(record)).as_bytes())
    )
}

pub(crate) fn ready_for_source(
    record: &MemoryRecord,
    now_ms: i64,
    source: &super::source::SourceInput,
) -> bool {
    if super::review_skip_reason(record).is_some() {
        return false;
    }
    let raw = raw_object(&record.raw_evidence);
    let Some(value) = raw.get(KEY) else {
        return true;
    };
    let Ok(work) = serde_json::from_value::<ReviewWork>(value.clone()) else {
        return false;
    };
    if work.format_version != 1 {
        return false;
    }
    if work.input_fingerprint != source_fingerprint(record, &source.digest)
        || work.pipeline_version != PIPELINE_VERSION
    {
        return true;
    }
    match work.state {
        WorkState::Running => now_ms >= work.lease_until_ms,
        WorkState::Retry => now_ms >= work.next_attempt_ms,
        _ => false,
    }
}

#[cfg(test)]
pub(crate) fn ready(record: &MemoryRecord, now_ms: i64) -> bool {
    super::source::host_source(record)
        .ok()
        .flatten()
        .is_some_and(|source| ready_for_source(record, now_ms, &source))
}

#[cfg(test)]
pub(crate) async fn try_claim(
    store: &Store,
    before: &MemoryRecord,
    now_ms: i64,
) -> Result<Option<MemoryRecord>, String> {
    let Some(source) = super::source::host_source(before).ok().flatten() else {
        return Ok(None);
    };
    try_claim_for_source(store, before, now_ms, &source).await
}

pub(crate) async fn try_claim_for_source(
    store: &Store,
    before: &MemoryRecord,
    now_ms: i64,
    source: &super::source::SourceInput,
) -> Result<Option<MemoryRecord>, String> {
    if !ready_for_source(before, now_ms, source) {
        return Ok(None);
    }
    let fingerprint = source_fingerprint(before, &source.digest);
    let previous = read_work(before).filter(|work| {
        work.input_fingerprint == fingerprint && work.pipeline_version == PIPELINE_VERSION
    });
    let attempts = previous.as_ref().map(|work| work.attempts).unwrap_or(0);
    let mut claimed = before.clone();
    let work = ReviewWork {
        format_version: 1,
        pipeline_version: PIPELINE_VERSION.into(),
        input_fingerprint: fingerprint,
        source_digest: source.digest.clone(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        state: if attempts >= MAX_ATTEMPTS {
            WorkState::Quarantined
        } else {
            WorkState::Running
        },
        attempts: attempts.saturating_add(1).min(MAX_ATTEMPTS),
        lease_until_ms: now_ms.saturating_add(LEASE_MS),
        next_attempt_ms: 0,
        updated_at_ms: now_ms,
    };
    write_work(&mut claimed, &work);
    if !store
        .replace_review_if_unchanged(before, &claimed)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(None);
    }
    Ok((work.state == WorkState::Running).then_some(claimed))
}

/// The result and checkpoint are committed by the same conditional row update.
fn prepare_finish(
    claimed: &MemoryRecord,
    mut after: MemoryRecord,
    outcome: WorkOutcome,
    now_ms: i64,
) -> Result<Option<MemoryRecord>, String> {
    let mut work = read_work(claimed).ok_or("Review claim missing")?;
    if work.state != WorkState::Running
        || work.input_fingerprint != source_fingerprint(&after, &work.source_digest)
    {
        return Ok(None);
    }
    if matches!(outcome, WorkOutcome::Completed | WorkOutcome::NoChange)
        && now_ms > work.lease_until_ms
    {
        return Ok(None);
    }
    work.state = match outcome {
        WorkOutcome::Completed => WorkState::Completed,
        WorkOutcome::NoChange => WorkState::NoChange,
        WorkOutcome::Quarantined => WorkState::Quarantined,
        WorkOutcome::Failed if work.attempts >= MAX_ATTEMPTS => WorkState::Quarantined,
        _ => WorkState::Retry,
    };
    if matches!(outcome, WorkOutcome::Cancelled) {
        work.attempts = work.attempts.saturating_sub(1);
    }
    work.updated_at_ms = now_ms;
    work.lease_until_ms = 0;
    work.next_attempt_ms = now_ms.saturating_add(if matches!(outcome, WorkOutcome::Cancelled) {
        5_000
    } else {
        (30_000_i64.saturating_mul(1_i64 << work.attempts.min(10))).min(MAX_BACKOFF_MS)
    });
    write_work(&mut after, &work);
    Ok(Some(after))
}

pub(crate) async fn finish_claim(
    store: &Store,
    claimed: &MemoryRecord,
    after: MemoryRecord,
    outcome: WorkOutcome,
    now_ms: i64,
) -> Result<bool, String> {
    let Some(after) = prepare_finish(claimed, after, outcome, now_ms)? else {
        return Ok(false);
    };
    store
        .replace_review_if_unchanged(claimed, &after)
        .await
        .map_err(|e| e.to_string())
}

/// Caller holds the source projection guard and revalidated the selected source.
pub(crate) async fn finish_claim_admitted(
    store: &Store,
    claimed: &MemoryRecord,
    after: MemoryRecord,
    outcome: WorkOutcome,
    now_ms: i64,
) -> Result<bool, String> {
    let Some(after) = prepare_finish(claimed, after, outcome, now_ms)? else {
        return Ok(false);
    };
    store
        .replace_review_if_unchanged_admitted(claimed, &after)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn reset_for_retry(store: &Store, before: &MemoryRecord) -> Result<bool, String> {
    let Some(work) = read_work(before) else {
        return Ok(false);
    };
    if !matches!(work.state, WorkState::Retry | WorkState::Quarantined) {
        return Ok(false);
    }
    let mut after = before.clone();
    let mut raw = raw_object(&after.raw_evidence);
    raw.as_object_mut().unwrap().remove(KEY);
    after.raw_evidence = raw.to_string();
    store
        .replace_review_if_unchanged(before, &after)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{MemoryRecord, Store};

    async fn fixture() -> (tempfile::TempDir, Store, MemoryRecord) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store = tokio::task::spawn_blocking(move || Store::new(&path).unwrap())
            .await
            .unwrap();
        let mut seed = MemoryRecord {
            id: "durable-review".into(),
            app_name: "Notes".into(),
            window_title: "Parser regression plan".into(),
            clean_text: "Keep the existing parser tests.".into(),
            memory_context: "Prior interpretation".into(),
            raw_evidence: r#"{"source_kind":"ax"}"#.into(),
            ..Default::default()
        };
        super::super::source::seed_test_source(&mut seed);
        store.add_batch_preserving_ids(&[seed]).await.unwrap();
        let before = store
            .get_memory_by_id("durable-review")
            .await
            .unwrap()
            .unwrap();
        (dir, store, before)
    }

    #[tokio::test]
    async fn previous_pipeline_checkpoint_is_due_for_new_representation() {
        let (_dir, store, before) = fixture().await;
        let claimed = try_claim(&store, &before, 1000).await.unwrap().unwrap();
        assert!(finish_claim(
            &store,
            &claimed,
            claimed.clone(),
            WorkOutcome::NoChange,
            1001
        )
        .await
        .unwrap());
        let mut row = store.get_memory_by_id(&before.id).await.unwrap().unwrap();
        let mut work = read_work(&row).unwrap();
        work.pipeline_version = "retained_source_review_v4".into();
        write_work(&mut row, &work);
        assert!(ready(&row, 1002));
    }

    #[tokio::test]
    async fn crashed_claim_recovers_after_lease_and_old_owner_cannot_publish() {
        let (_dir, store, before) = fixture().await;
        let claimed = try_claim(&store, &before, 1000).await.unwrap().unwrap();
        let current = store.get_memory_by_id(&before.id).await.unwrap().unwrap();
        assert!(try_claim(&store, &current, 1001).await.unwrap().is_none());
        let recovered = try_claim(&store, &current, 1000 + LEASE_MS + 1)
            .await
            .unwrap()
            .unwrap();
        let mut stale = claimed.clone();
        stale.display_summary = "Old owner output".into();
        assert!(
            !finish_claim(&store, &claimed, stale, WorkOutcome::Completed, 2000)
                .await
                .unwrap()
        );
        let mut final_row = recovered.clone();
        final_row.display_summary = "Recovered review output".into();
        assert!(finish_claim(
            &store,
            &recovered,
            final_row,
            WorkOutcome::Completed,
            1000 + LEASE_MS + 2
        )
        .await
        .unwrap());
        let complete = store.get_memory_by_id(&before.id).await.unwrap().unwrap();
        assert_eq!(complete.display_summary, "Recovered review output");
        assert!(try_claim(&store, &complete, 2000 + LEASE_MS)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn no_change_checkpoint_survives_reopen_without_duplicate_compute() {
        let (dir, store, before) = fixture().await;
        let claimed = try_claim(&store, &before, 1000).await.unwrap().unwrap();
        assert!(finish_claim(
            &store,
            &claimed,
            claimed.clone(),
            WorkOutcome::NoChange,
            1001
        )
        .await
        .unwrap());
        drop(store);
        let path = dir.path().to_path_buf();
        let reopened = tokio::task::spawn_blocking(move || Store::new(&path).unwrap())
            .await
            .unwrap();
        let row = reopened
            .get_memory_by_id(&before.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.memory_context, before.memory_context);
        assert!(try_claim(&reopened, &row, 1002).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn poison_input_backoff_is_bounded_and_explicit_retry_reopens_it() {
        let (_dir, store, mut row) = fixture().await;
        let mut now = 1000;
        for attempt in 0..MAX_ATTEMPTS {
            let claim = try_claim(&store, &row, now).await.unwrap().unwrap();
            assert!(
                finish_claim(&store, &claim, claim.clone(), WorkOutcome::Failed, now + 1)
                    .await
                    .unwrap()
            );
            row = store.get_memory_by_id(&row.id).await.unwrap().unwrap();
            assert!(try_claim(&store, &row, now + 2).await.unwrap().is_none());
            now += MAX_BACKOFF_MS + LEASE_MS;
            assert_eq!(read_work(&row).unwrap().attempts, attempt + 1);
        }
        assert!(try_claim(&store, &row, now).await.unwrap().is_none());
        assert!(reset_for_retry(&store, &row).await.unwrap());
        let retry = store.get_memory_by_id(&row.id).await.unwrap().unwrap();
        assert!(try_claim(&store, &retry, now).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn source_edits_create_new_work_but_generated_history_does_not() {
        let (_dir, store, before) = fixture().await;
        let claim = try_claim(&store, &before, 1000).await.unwrap().unwrap();
        assert_eq!(input_fingerprint(&claim), input_fingerprint(&before));
        let mut interpreted = claim.clone();
        interpreted.memory_context = "Derived interpretation".into();
        let mut raw: serde_json::Value = serde_json::from_str(&interpreted.raw_evidence).unwrap();
        raw["review_history"] = serde_json::json!([{"previous":"derived"}]);
        interpreted.raw_evidence = raw.to_string();
        assert_eq!(input_fingerprint(&interpreted), input_fingerprint(&before));
        let mut edited = claim.clone();
        edited.raw_evidence = r#"{"source_kind":"ocr"}"#.into();
        assert_ne!(input_fingerprint(&edited), input_fingerprint(&before));
        assert!(store
            .replace_review_if_unchanged(&claim, &edited)
            .await
            .unwrap());
        assert!(
            !finish_claim(&store, &claim, claim.clone(), WorkOutcome::Completed, 1001)
                .await
                .unwrap()
        );
    }
}
