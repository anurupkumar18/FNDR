//! Bounded, source-attributed daily observations with current dependency checks.
use super::{Citation, Line, OutputDoc, OutputKind, Section};
use crate::{memory_review::source, privacy::policy::PolicyStamp, storage::MemoryRecord, AppState};
use parking_lot::Mutex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, sync::OnceLock};

const MAX_ROWS: usize = 12;
const STALE: &str = "The source or privacy settings changed. Generate the output again.";

#[derive(Clone)]
struct Dependency {
    id: String,
    record_digest: String,
    source_digest: Option<String>,
}
#[derive(Clone)]
pub(crate) struct CheckedDoc {
    pub doc: OutputDoc,
    pub stamp: PolicyStamp,
    pub coverage: &'static str,
    deps: Vec<Dependency>,
}
#[derive(Serialize)]
pub struct OutputResponse {
    #[serde(flatten)]
    pub doc: OutputDoc,
    pub policy_stamp: PolicyStamp,
    pub coverage: &'static str,
}
impl CheckedDoc {
    pub fn response(&self) -> OutputResponse {
        OutputResponse {
            doc: self.doc.clone(),
            policy_stamp: self.stamp.clone(),
            coverage: self.coverage,
        }
    }
}
static DOCS: OnceLock<Mutex<VecDeque<CheckedDoc>>> = OnceLock::new();
fn docs() -> &'static Mutex<VecDeque<CheckedDoc>> {
    DOCS.get_or_init(|| Mutex::new(VecDeque::new()))
}
fn digest(record: &MemoryRecord) -> Result<String, String> {
    let raw = serde_json::from_str::<serde_json::Value>(&record.raw_evidence).unwrap_or_default();
    let bytes = serde_json::to_vec(&serde_json::json!({
        "id": record.id, "timestamp": record.timestamp, "start": record.timestamp_start, "end": record.timestamp_end,
        "app": record.app_name, "bundle": record.bundle_id, "url": record.url,
        "source_type": record.source_type, "source_kind": raw.get("source_kind"), "source_scope": raw.get("source_scope"),
        "consolidated": record.is_consolidated, "consolidated_from": record.consolidated_from,
    })).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
fn single_capture(record: &MemoryRecord) -> bool {
    record.timestamp > 0
        && record.timestamp_start == record.timestamp
        && record.timestamp_end == record.timestamp
        && !source::record_has_merged_source(record)
}

fn select_host_quote(input: &str, quotes: impl Iterator<Item = String>) -> Option<String> {
    quotes
        .filter(|quote| {
            !quote.trim().is_empty() && quote.chars().count() <= 1024 && input.contains(quote)
        })
        .next()
}

/// Selects a bounded scan and acquires the projection guard for source reads.
pub(crate) async fn prepare(
    state: &AppState,
    kind: OutputKind,
    start: i64,
    end: i64,
    stamp: PolicyStamp,
) -> Result<CheckedDoc, String> {
    let mut candidates = state
        .store
        .scan_review_rows(start, end, 0, 64)
        .await
        .map_err(|e| e.to_string())?;
    let scan_limited = candidates.len() == 64;
    candidates.sort_by_key(|row| std::cmp::Reverse(row.timestamp));
    let ids: Vec<String> = candidates
        .into_iter()
        .filter(|r| super::gather::is_own_work(&r.source_type))
        .map(|r| r.id)
        .collect();
    let mut partial = scan_limited;
    let guard = state.store.source_projection_guard().await;
    if !state.privacy_policy.is_current(&stamp)
        || state.is_incognito.load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(STALE.into());
    }
    let mut deps = Vec::new();
    let mut lines = Vec::new();
    let mut unavailable = false;
    let mut counts = std::collections::BTreeMap::<String, Vec<Citation>>::new();
    for id in &ids {
        if deps.len() == MAX_ROWS {
            partial = true;
            break;
        }
        let Some(record) =
            crate::context_runtime::current_projection_source(state, id, &stamp).await?
        else {
            unavailable = true;
            continue;
        };
        if !super::gather::is_own_work(&record.source_type)
            || !single_capture(&record)
            || record.timestamp < start
            || record.timestamp > end
        {
            unavailable = true;
            continue;
        }
        let source =
            source::resolve_admitted(state, id, &stamp, chrono::Utc::now().timestamp_millis())
                .await?;
        let source = source.and_then(|(_, input)| {
            if input
                .captured_at
                .is_none_or(|at| at == record.timestamp && at >= start && at <= end)
            {
                Some(input)
            } else {
                None
            }
        });
        let timestamp = chrono::DateTime::from_timestamp_millis(record.timestamp)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let raw =
            serde_json::from_str::<serde_json::Value>(&record.raw_evidence).unwrap_or_default();
        let unbound = record.source_type == "screen_visual"
            || raw.get("source_scope").and_then(|value| value.as_str())
                == Some("screen_unbound_v1")
            || matches!(
                raw.get("source_kind").and_then(|value| value.as_str()),
                Some("ocr" | "visual_capture")
            );
        let app = if unbound {
            "Screen capture"
        } else {
            &record.app_name
        };
        let source_digest = source.as_ref().map(|input| input.digest.clone());
        let quote = source.as_ref().and_then(|input| {
            if input.kind == "host_quotes_v2" {
                source::authorized_current_evidence(&record, &state.config.read().blocklist)
                    .ok()
                    .flatten()
                    .and_then(|evidence| {
                        select_host_quote(
                            &input.text,
                            evidence
                                .statements
                                .into_iter()
                                .map(|statement| statement.quote),
                        )
                    })
            } else if input.text.chars().count() <= 1024 {
                Some(input.text.clone())
            } else {
                None
            }
        });
        let text = if kind == OutputKind::Timesheet {
            format!("{app} · {timestamp}")
        } else if let Some(quote) = quote {
            format!("Source recorded in {app} at {timestamp}: {quote}")
        } else {
            unavailable = true;
            format!("Saved capture in {app} at {timestamp}")
        };
        counts
            .entry(app.to_string())
            .or_default()
            .push(Citation::memory(id));
        deps.push(Dependency {
            id: id.clone(),
            record_digest: digest(&record)?,
            source_digest,
        });
        lines.push(Line {
            text,
            project: None,
            citations: vec![Citation::memory(id)],
        });
    }
    let coverage = if partial {
        "partial"
    } else if unavailable {
        "text_unavailable"
    } else if deps.is_empty() {
        "no_eligible_records"
    } else {
        "available"
    };
    let heading = if kind == OutputKind::Timesheet {
        "Capture coverage (duration not recorded)"
    } else {
        "Recorded observations"
    };
    let mut sections = Vec::new();
    if kind == OutputKind::Timesheet {
        let count_lines = counts
            .into_iter()
            .map(|(app, citations)| Line {
                text: format!("{app}: {} included captures", citations.len()),
                project: None,
                citations,
            })
            .collect();
        sections.push(Section {
            heading: "Included captures by app".into(),
            lines: count_lines,
        });
    }
    sections.push(Section {
        heading: heading.into(),
        lines,
    });
    let day = |ms| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|t| t.with_timezone(&chrono::Local).format("%b %-d").to_string())
            .unwrap_or_default()
    };
    let first = day(start);
    let last = day(end);
    let range = if first == last {
        first
    } else {
        format!("{first} to {last}")
    };
    let doc = OutputDoc {
        id: uuid::Uuid::new_v4().to_string(),
        kind,
        title: format!(
            "{} · {range}",
            match kind {
                OutputKind::Standup => "Standup",
                OutputKind::WeeklyStatus => "Weekly status",
                OutputKind::Timesheet => "Capture activity",
            }
        ),
        start_ms: start,
        end_ms: end,
        generated_at_ms: chrono::Utc::now().timestamp_millis(),
        model_polished: false,
        sections,
    };
    let entry = CheckedDoc {
        doc,
        stamp: stamp.clone(),
        coverage,
        deps,
    };
    state.privacy_policy.publish_if_current(&stamp, || ())?;
    drop(guard);
    Ok(entry)
}

pub(crate) async fn admit<T>(
    state: &AppState,
    entry: &CheckedDoc,
    publish: impl FnOnce() -> T,
) -> Result<T, String> {
    let _guard = state.store.source_projection_guard().await;
    for dep in &entry.deps {
        let Some(record) =
            crate::context_runtime::current_projection_source(state, &dep.id, &entry.stamp).await?
        else {
            return Err(STALE.into());
        };
        if !single_capture(&record) || digest(&record)? != dep.record_digest {
            return Err(STALE.into());
        }
        let current = source::resolve_admitted(
            state,
            &dep.id,
            &entry.stamp,
            chrono::Utc::now().timestamp_millis(),
        )
        .await?;
        if current.and_then(|(_, input)| {
            if input.captured_at.is_none_or(|at| {
                at == record.timestamp && at >= entry.doc.start_ms && at <= entry.doc.end_ms
            }) {
                Some(input.digest)
            } else {
                None
            }
        }) != dep.source_digest
        {
            return Err(STALE.into());
        }
    }
    state
        .privacy_policy
        .publish_if_current(&entry.stamp, publish)
}
pub(crate) fn remember(entry: CheckedDoc) {
    let mut entries = docs().lock();
    entries.retain(|old| old.doc.id != entry.doc.id);
    entries.push_back(entry);
    while entries.len() > 8 {
        entries.pop_front();
    }
}
pub(crate) fn get(id: &str) -> Option<CheckedDoc> {
    docs()
        .lock()
        .iter()
        .find(|entry| entry.doc.id == id)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn quote_outside_canonical_source_budget_is_not_selected() {
        let selected = "Context\nDo not deploy yet.\nPending review";
        let quotes = vec![
            "Excluded later observation".to_string(),
            selected.to_string(),
        ];
        assert_eq!(
            select_host_quote(selected, quotes.into_iter()).as_deref(),
            Some(selected)
        );
        assert_eq!(
            select_host_quote(
                selected,
                ["Excluded later observation".to_string()].into_iter()
            ),
            None
        );
    }

    fn state(path: &std::path::Path) -> AppState {
        let store = Arc::new(crate::storage::Store::new(path).unwrap());
        let state_store = Arc::new(crate::storage::StateStore::new(path).unwrap());
        AppState::new(
            path.to_path_buf(),
            crate::config::Config::default(),
            store.clone(),
            state_store,
            crate::graph::GraphStore::new(store),
            None,
        )
    }
    fn record(id: &str, at: i64) -> MemoryRecord {
        MemoryRecord {
            id: id.into(),
            timestamp: at,
            timestamp_start: at,
            timestamp_end: at,
            app_name: "Editor".into(),
            window_title: "Synthetic implementation".into(),
            source_type: "screen".into(),
            clean_text: "Migration review\nReason: retain the exact negation.\nDo not deploy yet."
                .into(),
            snippet:
                "An unrelated generated description should never be reported as completed work."
                    .into(),
            ..Default::default()
        }
    }
    #[test]
    fn checked_output_uses_exact_source_and_rejects_deleted_or_changed_policy() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let at = chrono::Utc::now().timestamp_millis();
            let mut row = record("source-one", at);
            source::seed_test_source(&mut row);
            state
                .store
                .add_batch_preserving_ids(&[row.clone()])
                .await
                .unwrap();
            let stamp = state.privacy_policy.snapshot().unwrap();
            let entry = prepare(&state, OutputKind::Standup, at - 1, at + 1, stamp)
                .await
                .unwrap();
            assert_eq!(entry.doc.line_count(), 1);
            let text = &entry.doc.sections[0].lines[0].text;
            assert!(text.contains("Reason: retain the exact negation"));
            assert!(!text.contains("generated description"));
            admit(&state, &entry, || ()).await.unwrap();
            let fence = state.begin_privacy_mutation();
            fence.finish();
            assert!(admit(&state, &entry, || ()).await.is_err());
            let fresh = prepare(
                &state,
                OutputKind::Standup,
                at - 1,
                at + 1,
                state.privacy_policy.snapshot().unwrap(),
            )
            .await
            .unwrap();
            state.store.delete_memory_by_id(&row.id).await.unwrap();
            assert!(admit(&state, &fresh, || ()).await.is_err());
        });
    }
    #[test]
    fn verbatim_with_different_capture_time_is_metadata_only() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        state.config.write().verbatim.enabled = true;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let at = chrono::Utc::now().timestamp_millis() - 1_000;
            let row = record("different-verbatim-time", at);
            state
                .store
                .add_batch_preserving_ids(&[row.clone()])
                .await
                .unwrap();
            state
                .store
                .put_verbatim(&[crate::storage::VerbatimEntry {
                    memory_id: row.id.clone(),
                    text: "Retained source from a different moment".into(),
                    captured_at: at - 1,
                }])
                .await
                .unwrap();
            let entry = prepare(
                &state,
                OutputKind::Standup,
                at - 2,
                at + 2,
                state.privacy_policy.snapshot().unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(entry.coverage, "text_unavailable");
            assert!(entry.doc.sections[0].lines[0]
                .text
                .starts_with("Saved capture in Editor"));
            assert!(!entry.doc.sections[0].lines[0]
                .text
                .contains("different moment"));
        });
    }
    #[test]
    fn candidate_scan_skips_merged_rows_and_keeps_a_later_valid_source() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let at = chrono::Utc::now().timestamp_millis() - 100;
            let mut valid = record("valid", at);
            source::seed_test_source(&mut valid);
            let mut rows = vec![valid];
            for i in 1..=13 {
                let mut merged = record(&format!("merged-{i}"), at + i);
                merged.consolidated_from.push(format!("old-{i}"));
                rows.push(merged);
            }
            state.store.add_batch_preserving_ids(&rows).await.unwrap();
            let stamp = state.privacy_policy.snapshot().unwrap();
            let entry = prepare(&state, OutputKind::Standup, at - 1, at + 100, stamp)
                .await
                .unwrap();
            assert_eq!(entry.doc.line_count(), 1);
            assert_eq!(
                entry.doc.sections[0].lines[0].citations[0]
                    .memory_id
                    .as_deref(),
                Some("valid")
            );
        });
    }
    #[test]
    fn screen_unbound_classification_is_in_metadata_fingerprint() {
        let mut row = record("one", 100);
        row.raw_evidence = r#"{"source_kind":"ax"}"#.into();
        let original = digest(&row).unwrap();
        row.raw_evidence = r#"{"source_kind":"ax","source_scope":"screen_unbound_v1"}"#.into();
        assert_ne!(digest(&row).unwrap(), original);
    }

    #[test]
    fn fingerprint_ignores_access_bookkeeping_but_tracks_output_identity() {
        let mut row = record("one", 100);
        let original = digest(&row).unwrap();
        row.last_accessed_at = 999;
        row.decay_score = 0.5;
        assert_eq!(digest(&row).unwrap(), original);
        row.app_name = "Different editor".into();
        assert_ne!(digest(&row).unwrap(), original);
    }
    #[test]
    fn merged_rows_are_not_assigned_a_single_capture_time() {
        let mut row = record("one", 100);
        assert!(single_capture(&row));
        row.consolidated_from.push("old".into());
        assert!(!single_capture(&row));
    }
}
