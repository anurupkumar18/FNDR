//! Bounded retained source for maintenance; derived descriptions are not evidence.
use crate::{
    privacy::policy::PolicyStamp,
    storage::{MemoryRecord, VerbatimEntry},
    AppState,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;

#[path = "source_origin.rs"]
mod source_origin;
pub(crate) use source_origin::{
    authorized_current_evidence, current_source_evidence, preserve_merged_source_origin,
    record_has_merged_source, stamp_current_source_origin,
};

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
    canonical_host(record, current_source_evidence(record)?)
}

fn authorized_host_source(
    record: &MemoryRecord,
    blocklist: &[String],
) -> Result<Option<SourceInput>, String> {
    canonical_host(record, authorized_current_evidence(record, blocklist)?)
}

fn canonical_host(
    record: &MemoryRecord,
    evidence: Option<crate::inference::extraction_evidence::ExtractionEvidence>,
) -> Result<Option<SourceInput>, String> {
    let Some(evidence) = evidence else {
        return Ok(None);
    };
    let origin = source_origin::origin_digest_value(record, &evidence.source_sha256)?;
    let mut components = Vec::new();
    for evidence in [evidence] {
        let mut lines = BTreeMap::<u32, String>::new();
        let mut refs = Vec::new();
        let mut source_end = None;
        for statement in &evidence.statements {
            let parts = statement.quote.split('\n').collect::<Vec<_>>();
            let start = statement.line.saturating_sub(2) + 1;
            let end = start
                .checked_add(
                    u32::try_from(parts.len().saturating_sub(1))
                        .map_err(|_| "Invalid source window")?,
                )
                .ok_or("Invalid source window")?;
            if parts.is_empty()
                || parts.len() > 3
                || end > 4000
                || statement.line < start
                || statement.line > end
                || end.saturating_sub(statement.line) > 1
                || (statement.line > 1 && parts.len() < 2)
                || parts[(statement.line - start) as usize].trim().is_empty()
            {
                return Err("Invalid source window".into());
            }
            if end == statement.line {
                if source_end.is_some_and(|prior| prior != end) {
                    return Err("Conflicting source boundaries".into());
                }
                source_end = Some(end);
            }
            for (offset, text) in parts.iter().enumerate() {
                let line = start
                    .checked_add(u32::try_from(offset).map_err(|_| "Invalid source window")?)
                    .ok_or("Invalid source window")?;
                if let Some(previous) = lines.get(&line) {
                    if previous != text {
                        return Err("Conflicting source windows".into());
                    }
                } else {
                    lines.insert(line, (*text).to_string());
                }
            }
            refs.push((
                start,
                end,
                json!({"kind": statement.kind, "line": statement.line, "quote": statement.quote}),
            ));
        }
        if source_end.is_some_and(|end| lines.keys().any(|line| *line > end)) {
            return Err("Conflicting source boundaries".into());
        }
        let mut iter = lines.into_iter().peekable();
        while let Some((start, first)) = iter.next() {
            let mut end = start;
            let mut physical_lines = vec![first];
            while iter
                .peek()
                .is_some_and(|(line, _)| end.checked_add(1) == Some(*line))
            {
                let (line, text) = iter.next().unwrap();
                end = line;
                physical_lines.push(text);
            }
            let references = refs
                .iter()
                .filter(|(first, last, _)| *first <= end && *last >= start)
                .map(|(_, _, value)| value.clone())
                .collect::<Vec<_>>();
            components.push((physical_lines.join("\n"), json!({"source_sha256": evidence.source_sha256, "start": start, "end": end, "lines": physical_lines, "references": references})));
        }
    }
    let mut selected = Vec::new();
    let mut provenance = Vec::new();
    let mut count = 0;
    for (text, component) in components {
        let next = text.chars().count() + if selected.is_empty() { 0 } else { 2 };
        if count + next > MAX_SOURCE_CHARS {
            if selected.is_empty() {
                return Err("Source component exceeds budget".into());
            }
            break;
        }
        count += next;
        selected.push(text);
        provenance.push(component);
    }
    if selected.is_empty() {
        return Ok(None);
    }
    let text = selected.join("\n\n");
    let digest = format!(
        "{:x}",
        Sha256::digest(
            json!({"kind":"host_quotes_v2", "origin":origin, "components":provenance})
                .to_string()
                .as_bytes()
        )
    );
    Ok(Some(SourceInput {
        kind: "host_quotes_v2",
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
    if record_has_merged_source(record) {
        return None;
    }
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
    let host = authorized_host_source(&record, &state.config.read().blocklist);
    match host {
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
        match authorized_host_source(record, &blocklist) {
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
    let mut fresh = record.clone();
    fresh.is_consolidated = false;
    fresh.consolidated_from.clear();
    fresh.timestamp_start = fresh.timestamp;
    fresh.timestamp_end = fresh.timestamp;
    stamp_current_source_origin(&mut fresh);
    record.raw_evidence = fresh.raw_evidence;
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

    fn evidence(hash: char, statements: Vec<Value>) -> Value {
        json!({"version":1, "source_sha256":hash.to_string().repeat(64), "statements":statements, "issues":[]})
    }

    fn reference(line: u32, quote: &str) -> Value {
        json!({"kind":"observation", "line":line, "quote":quote})
    }

    #[test]
    fn overlapping_host_windows_preserve_physical_lines_and_qualifiers() {
        let record = MemoryRecord {
            raw_evidence: json!({"source_evidence":evidence('a', vec![
                reference(1, "cargo test --lib\nMira: Do not ship"),
                reference(2, "cargo test --lib\nMira: Do not ship\n"),
                reference(4, "\nPending verification"),
            ])})
            .to_string(),
            ..Default::default()
        };
        let result = host_source(&record).unwrap().unwrap();
        assert_eq!(
            result.text,
            "cargo test --lib\nMira: Do not ship\n\nPending verification"
        );
        assert_eq!(result.text.matches("cargo test --lib").count(), 1);
        let mut changed = record.clone();
        let mut raw: Value = serde_json::from_str(&changed.raw_evidence).unwrap();
        raw["source_evidence"]["statements"][0]["kind"] = json!("intent");
        changed.raw_evidence = raw.to_string();
        assert_ne!(
            result.digest,
            host_source(&changed).unwrap().unwrap().digest
        );
    }

    #[test]
    fn real_extraction_windows_reconstruct_one_cargo_run() {
        let input =
            "$ cargo test --lib\nrunning 12 tests\ntest parser::case ... ok\ntest result: ok";
        let mut draft = crate::inference::StructuredMemoryExtraction::default();
        draft.source_refs.intent = vec![json!(1), json!(2)];
        draft.source_refs.actions = vec![json!(3)];
        crate::inference::extraction_evidence::finalize_extraction(&mut draft, input);
        let record = MemoryRecord {
            raw_evidence: json!({"source_evidence":draft.source_evidence}).to_string(),
            ..Default::default()
        };
        let source = host_source(&record).unwrap().unwrap();
        assert_eq!(source.text, input);
        assert_eq!(source.text.matches("$ cargo test --lib").count(), 1);
        assert_eq!(source.text.matches("running 12 tests").count(), 1);
    }

    #[test]
    fn host_windows_retain_distinct_positions_and_snapshots_and_reject_conflicts() {
        let mut record = MemoryRecord { raw_evidence: json!({
            "source_evidence":evidence('a', vec![reference(1, "Repeated line\nQualifier"), reference(5, "Previous\nRepeated line\nQualifier")]),
            "source_evidence_history":[evidence('b', vec![reference(1, "Repeated line\nQualifier")])]
        }).to_string(), ..Default::default() };
        assert!(
            host_source(&record).is_err(),
            "unknown historical origin must refuse"
        );
        let mut raw: Value = serde_json::from_str(&record.raw_evidence).unwrap();
        raw.as_object_mut()
            .unwrap()
            .remove("source_evidence_history");
        record.raw_evidence = raw.to_string();
        let result = host_source(&record).unwrap().unwrap();
        assert_eq!(result.text.matches("Repeated line").count(), 2);
        record.raw_evidence = json!({"source_evidence":evidence('a', vec![
            reference(1, "One\nTwo"), reference(2, "One\nChanged\nThree")
        ])})
        .to_string();
        assert!(host_source(&record).is_err());
        record.raw_evidence =
            json!({"source_evidence":evidence('a', vec![reference(3, "only one line")])})
                .to_string();
        assert!(host_source(&record).is_err());
        record.raw_evidence = json!({"source_evidence":evidence('a', vec![reference(1, "end"), reference(3, "later\nline\nlast")])}).to_string();
        assert!(host_source(&record).is_err());
        record.raw_evidence =
            json!({"source_evidence":evidence('a', vec![reference(4001, "before\nafter")])})
                .to_string();
        assert!(host_source(&record).is_err());
    }

    #[test]
    fn host_windows_use_whole_components_within_budget() {
        let a = "a".repeat(1000);
        let b = "b".repeat(1000);
        let c = "c".repeat(1000);
        let d = "d".repeat(1000);
        let window = |text: &str| format!("{text}\nx\ny");
        let record = MemoryRecord { raw_evidence: json!({
            "source_evidence": evidence('a', vec![reference(2, &window(&a)), reference(6, &window(&b)), reference(10, &window(&c)), reference(14, &window(&d))])
        }).to_string(), ..Default::default() };
        let result = host_source(&record).unwrap().unwrap();
        assert_eq!(
            result.text,
            format!("{}\n\n{}\n\n{}", window(&a), window(&b), window(&c))
        );
        let line = "x".repeat(340);
        let mut connected = vec![reference(1, &format!("{line}\n{line}"))];
        for anchor in [4, 6, 8, 10] {
            connected.push(reference(anchor, &format!("{line}\n{line}\n{line}")));
        }
        connected.push(reference(12, &format!("{line}\n{line}")));
        let too_large = MemoryRecord {
            raw_evidence: json!({"source_evidence":evidence('a', connected)}).to_string(),
            ..Default::default()
        };
        assert!(host_source(&too_large).is_err());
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
        assert_eq!(source.kind, "host_quotes_v2");
        record.clean_text = "Generated snippet says ship.".into();
        assert_eq!(host_source(&record).unwrap().unwrap(), source);
        let mut changed: Value = serde_json::from_str(&record.raw_evidence).unwrap();
        changed["source_evidence"]["source_sha256"] = json!("b".repeat(64));
        record.raw_evidence = changed.to_string();
        assert!(
            host_source(&record).is_err(),
            "SHA mismatch cannot inherit origin"
        );
        changed["source_evidence_origin"]["source_sha256"] = json!("b".repeat(64));
        let old = changed["source_evidence"].clone();
        changed["source_evidence"]["statements"] = json!([]);
        changed["source_evidence_history"] = json!([old]);
        record.raw_evidence = changed.to_string();
        assert!(host_source(&record).unwrap().is_none());
        record.raw_evidence = r#"{"source_evidence":{"version":99}}"#.into();
        assert!(host_source(&record).is_err());
    }
}
