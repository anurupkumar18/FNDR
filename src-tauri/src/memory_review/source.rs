//! Bounded retained source for maintenance; derived descriptions are not evidence.
use crate::{
    privacy::policy::PolicyStamp,
    storage::{MemoryRecord, VerbatimEntry},
    AppState,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::Ordering;

const MAX_SOURCE_CHARS: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceInput {
    pub kind: &'static str,
    pub text: String,
    pub digest: String,
    pub captured_at: Option<i64>,
}

fn source(kind: &'static str, text: String, captured_at: Option<i64>) -> SourceInput {
    let payload = json!({"kind":kind,"text":text,"captured_at":captured_at});
    SourceInput {
        kind,
        text,
        captured_at,
        digest: format!("{:x}", Sha256::digest(payload.to_string().as_bytes())),
    }
}

/// Returns an error for unsupported or malformed source markers; those cannot
/// silently fall back to other text or an older snapshot.
pub(crate) fn host_source(record: &MemoryRecord) -> Result<Option<SourceInput>, String> {
    let raw = record.raw_evidence.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let value: Value = match serde_json::from_str::<Value>(raw) {
        Ok(value) if value.is_object() => value,
        _ if !raw.contains("source_evidence") => return Ok(None),
        _ => return Err("Invalid source metadata".into()),
    };
    let mut snapshots = Vec::new();
    if let Some(current) = value.get("source_evidence").filter(|v| !v.is_null()) {
        snapshots.push(current);
    }
    if let Some(history) = value.get("source_evidence_history") {
        let history = history.as_array().ok_or("Invalid source history")?;
        if history.len() > 3 {
            return Err("Source history exceeds budget".into());
        }
        snapshots.extend(history);
    }
    for snapshot in &snapshots {
        let single = json!({"source_evidence":snapshot}).to_string();
        if crate::inference::extraction_evidence::source_evidence_sets_from_raw(&single).len() != 1
        {
            return Err("Unsupported source metadata".into());
        }
    }
    let mut quotes = Vec::new();
    let mut provenance = Vec::new();
    let mut count = 0;
    for evidence in crate::inference::extraction_evidence::source_evidence_sets_from_raw(raw) {
        for statement in &evidence.statements {
            if quotes.contains(&statement.quote) {
                continue;
            }
            let length = statement.quote.chars().count();
            if count + length + if quotes.is_empty() { 0 } else { 2 } > MAX_SOURCE_CHARS {
                break;
            }
            count += length + if quotes.is_empty() { 0 } else { 2 };
            quotes.push(statement.quote.clone());
            provenance.push(json!({"source_sha256": evidence.source_sha256, "kind": statement.kind, "line": statement.line, "quote": statement.quote}));
        }
    }
    if quotes.is_empty() {
        return Ok(None);
    }
    let text = quotes.join("\n\n");
    let digest = format!(
        "{:x}",
        Sha256::digest(
            json!({"kind":"host_quotes_v1", "provenance":provenance})
                .to_string()
                .as_bytes()
        )
    );
    Ok(Some(SourceInput {
        kind: "host_quotes_v1",
        text,
        digest,
        captured_at: None,
    }))
}

fn from_entry(
    record: &MemoryRecord,
    entry: Option<&VerbatimEntry>,
    state: &AppState,
    now_ms: i64,
) -> Option<SourceInput> {
    let entry = entry?;
    let config = state.config.read();
    if !config.verbatim.enabled
        || entry.captured_at <= 0
        || entry.captured_at > now_ms
        || now_ms.saturating_sub(entry.captured_at)
            > i64::from(config.verbatim.retention_days) * 86_400_000
        || !crate::context_runtime::retrieve::memory_is_permitted(record, &config.blocklist)
    {
        return None;
    }
    let capped = crate::verbatim::cap_text(
        &entry.text,
        config.verbatim.max_bytes_per_memory.min(16 * 1024),
    );
    let mut bounded: String = capped.chars().take(MAX_SOURCE_CHARS).collect();
    if capped.len() < entry.text.trim().len() || bounded.len() < capped.len() {
        let end = bounded.rfind('\n')?;
        bounded.truncate(end);
    }
    (!bounded.trim().is_empty()).then(|| source("verbatim_v1", bounded, Some(entry.captured_at)))
}

/// Caller must hold this Store's source_projection_guard.
pub(crate) async fn resolve_admitted(
    state: &AppState,
    id: &str,
    stamp: &PolicyStamp,
    now_ms: i64,
) -> Result<Option<(MemoryRecord, SourceInput)>, String> {
    if state.is_incognito.load(Ordering::SeqCst) || !state.privacy_policy.is_current(stamp) {
        return Ok(None);
    }
    let mut parents = state
        .store
        .get_memories_by_ids(&[id.to_owned()])
        .await
        .map_err(|e| e.to_string())?;
    let Some(record) = parents.remove(id).filter(|record| record.id == id) else {
        return Ok(None);
    };
    if !crate::context_runtime::retrieve::memory_is_permitted(
        &record,
        &state.config.read().blocklist,
    ) {
        return Ok(None);
    }
    match host_source(&record) {
        Ok(Some(input)) => Ok(Some((record, input))),
        Err(_) => Ok(None),
        Ok(None) => {
            let entries = state
                .store
                .verbatim_entries_unchecked(&[id.to_owned()])
                .await
                .map_err(|e| e.to_string())?;
            Ok(from_entry(&record, entries.get(id), state, now_ms).map(|input| (record, input)))
        }
    }
}

pub(crate) async fn resolve_state(
    state: &AppState,
    id: &str,
    stamp: &PolicyStamp,
    now_ms: i64,
) -> Result<Option<(MemoryRecord, SourceInput)>, String> {
    let _guard = state.store.source_projection_guard().await;
    resolve_admitted(state, id, stamp, now_ms).await
}

pub(crate) async fn resolve_page(
    state: &AppState,
    rows: &[MemoryRecord],
    stamp: &PolicyStamp,
    now_ms: i64,
) -> Result<HashMap<String, SourceInput>, String> {
    if rows.len() > 64 {
        return Err("Review source page exceeds budget".into());
    }
    let _guard = state.store.source_projection_guard().await;
    if state.is_incognito.load(Ordering::SeqCst) || !state.privacy_policy.is_current(stamp) {
        return Ok(HashMap::new());
    }
    let ids = rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
    let parents = state
        .store
        .get_memories_by_ids(&ids)
        .await
        .map_err(|e| e.to_string())?;
    let (blocklist, verbatim_enabled) = {
        let config = state.config.read();
        (config.blocklist.clone(), config.verbatim.enabled)
    };
    let mut inputs = HashMap::new();
    let mut fallback = Vec::new();
    for (id, record) in &parents {
        if record.id != *id
            || !crate::context_runtime::retrieve::memory_is_permitted(record, &blocklist)
        {
            continue;
        }
        match host_source(record) {
            Ok(Some(input)) => {
                inputs.insert(id.clone(), input);
            }
            Ok(None) if verbatim_enabled => fallback.push(id.clone()),
            _ => {}
        }
    }
    let entries = state
        .store
        .verbatim_entries_unchecked(&fallback)
        .await
        .map_err(|e| e.to_string())?;
    for id in fallback {
        if let Some(input) = parents
            .get(&id)
            .and_then(|record| from_entry(record, entries.get(&id), state, now_ms))
        {
            inputs.insert(id, input);
        }
    }
    if !state.privacy_policy.is_current(stamp) || state.is_incognito.load(Ordering::SeqCst) {
        return Ok(HashMap::new());
    }
    Ok(inputs)
}

#[cfg(test)]
pub(crate) fn seed_test_source(record: &mut MemoryRecord) {
    let mut draft = crate::inference::StructuredMemoryExtraction::default();
    draft.source_refs.actions = vec![serde_json::json!(1)];
    crate::inference::extraction_evidence::finalize_extraction(&mut draft, &record.clean_text);
    let mut raw = serde_json::from_str::<Value>(&record.raw_evidence)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    raw["source_evidence"] = serde_json::to_value(draft.source_evidence).unwrap();
    record.raw_evidence = raw.to_string();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn source_resolution_never_follows_a_consolidated_alias() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store_path = path.clone();
        let store = std::sync::Arc::new(
            tokio::task::spawn_blocking(move || crate::storage::Store::new(&store_path).unwrap())
                .await
                .unwrap(),
        );
        let state_path = path.clone();
        let state_store = std::sync::Arc::new(
            tokio::task::spawn_blocking(move || {
                crate::storage::StateStore::new(&state_path).unwrap()
            })
            .await
            .unwrap(),
        );
        let state = AppState::new(
            path,
            crate::config::Config::default(),
            store.clone(),
            state_store,
            crate::graph::GraphStore::new(store.clone()),
            None,
        );
        let mut record = MemoryRecord {
            id: "current".into(),
            app_name: "Editor".into(),
            window_title: "Parser migration".into(),
            clean_text: "Keep the parser regression tests.".into(),
            consolidated_from: vec!["old".into()],
            ..Default::default()
        };
        seed_test_source(&mut record);
        store.add_batch_preserving_ids(&[record]).await.unwrap();
        let stamp = state.privacy_policy.snapshot().unwrap();
        assert!(
            resolve_state(&state, "old", &stamp, chrono::Utc::now().timestamp_millis())
                .await
                .unwrap()
                .is_none()
        );
        assert!(resolve_state(
            &state,
            "current",
            &stamp,
            chrono::Utc::now().timestamp_millis()
        )
        .await
        .unwrap()
        .is_some());
    }

    #[test]
    fn host_quotes_are_bounded_and_unsupported_metadata_fails_closed() {
        let mut record = MemoryRecord {
            clean_text: "Original source says do not ship.".into(),
            ..Default::default()
        };
        seed_test_source(&mut record);
        let source = host_source(&record).unwrap().unwrap();
        assert!(source.text.contains("do not ship"));
        assert_eq!(source.kind, "host_quotes_v1");
        record.clean_text = "Generated snippet says ship.".into();
        assert_eq!(host_source(&record).unwrap().unwrap(), source);
        let first = source.digest.clone();
        let mut changed: Value = serde_json::from_str(&record.raw_evidence).unwrap();
        changed["source_evidence"]["source_sha256"] = json!("b".repeat(64));
        record.raw_evidence = changed.to_string();
        assert_ne!(host_source(&record).unwrap().unwrap().digest, first);
        let old = changed["source_evidence"].clone();
        changed["source_evidence"]["statements"] = json!([]);
        changed["source_evidence_history"] = json!([old]);
        record.raw_evidence = changed.to_string();
        assert!(host_source(&record).unwrap().is_none());
        record.raw_evidence = r#"{"source_evidence":{"version":99}}"#.into();
        assert!(host_source(&record).is_err());
    }
}
