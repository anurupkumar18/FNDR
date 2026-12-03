//! Current source identity is independent of a merged row's chosen title/app.
use crate::{inference::extraction_evidence::ExtractionEvidence, storage::MemoryRecord};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const KEY: &str = "source_evidence_origin";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    version: u8,
    source_sha256: String,
    app_name: String,
    bundle_id: Option<String>,
    window_title: String,
    url: Option<String>,
}

/// This predicate deliberately treats malformed history markers as merged.
/// Current origin never authenticates older review/quote/visual history.
pub(crate) fn record_has_merged_source(record: &MemoryRecord) -> bool {
    record.is_consolidated
        || !record.consolidated_from.is_empty()
        || (record.timestamp_start != 0 && record.timestamp_start != record.timestamp)
        || (record.timestamp_end != 0 && record.timestamp_end != record.timestamp)
        || match serde_json::from_str::<Value>(&record.raw_evidence) {
            Ok(raw) => raw
                .get("source_evidence_history")
                .is_some_and(|history| history.as_array().is_none_or(|rows| !rows.is_empty())),
            Err(_) => record.raw_evidence.contains("source_evidence_history"),
        }
}

fn parent_origin(record: &MemoryRecord, hash: &str) -> Origin {
    Origin {
        version: 1,
        source_sha256: hash.into(),
        app_name: record.app_name.clone(),
        bundle_id: record.bundle_id.clone(),
        window_title: record.window_title.clone(),
        url: record.url.clone(),
    }
}

fn current(record: &MemoryRecord) -> Result<Option<(Value, ExtractionEvidence)>, String> {
    let raw = record.raw_evidence.trim();
    let value = match serde_json::from_str::<Value>(raw) {
        Ok(value) if value.is_object() => value,
        _ if !raw.contains("source_evidence") => return Ok(None),
        _ => return Err("Invalid source metadata".into()),
    };
    if value.get("source_scope").and_then(Value::as_str) == Some("screen_unbound_v1")
        || matches!(
            value.get("source_kind").and_then(Value::as_str),
            Some("ocr" | "visual_capture")
        )
    {
        return Err("Screen text is not bound to the foreground source".into());
    }
    let Some(marker) = value
        .get("source_evidence")
        .filter(|value| !value.is_null())
    else {
        if record_has_merged_source(record) {
            return Err("Merged source origin unavailable".into());
        }
        return Ok(None);
    };
    let mut snapshots = crate::inference::extraction_evidence::source_evidence_sets_from_raw(
        &json!({"source_evidence":marker}).to_string(),
    );
    let evidence = snapshots
        .pop()
        .ok_or("Unsupported current source metadata")?;
    Ok(Some((value, evidence)))
}

fn origin(record: &MemoryRecord, raw: &Value, hash: &str) -> Result<Origin, String> {
    let bound = if let Some(value) = raw.get(KEY) {
        serde_json::from_value::<Origin>(value.clone()).map_err(|_| "Invalid source origin")?
    } else {
        if record_has_merged_source(record) {
            return Err("Merged source origin unavailable".into());
        }
        parent_origin(record, hash)
    };
    if bound.version != 1 || bound.source_sha256 != hash || !origin_is_bounded(&bound) {
        return Err("Invalid source origin".into());
    }
    Ok(bound)
}

// Byte limits apply before persisting a new binding and to legacy fallback.
fn origin_is_bounded(bound: &Origin) -> bool {
    bound.app_name.len() <= 1024
        && bound.bundle_id.as_ref().is_none_or(|v| v.len() <= 1024)
        && bound.window_title.len() <= 4096
        && bound.url.as_ref().is_none_or(|v| v.len() <= 8192)
}

/// Config-free callers can only consume an origin identical to the parent.
/// Callers still authorize that parent before publishing any result.
pub(crate) fn current_source_evidence(
    record: &MemoryRecord,
) -> Result<Option<ExtractionEvidence>, String> {
    let Some((raw, evidence)) = current(record)? else {
        return Ok(None);
    };
    if origin(record, &raw, &evidence.source_sha256)?
        != parent_origin(record, &evidence.source_sha256)
    {
        return Err("Source origin needs independent policy authorization".into());
    }
    Ok(Some(evidence))
}

pub(crate) fn authorized_current_evidence(
    record: &MemoryRecord,
    blocklist: &[String],
) -> Result<Option<ExtractionEvidence>, String> {
    if !crate::context_runtime::retrieve::memory_is_permitted(record, blocklist) {
        return Err("Source parent is not permitted".into());
    }
    let Some((raw, evidence)) = current(record)? else {
        return Ok(None);
    };
    let bound = origin(record, &raw, &evidence.source_sha256)?;
    if crate::privacy::Blocklist::is_internal_app(&bound.app_name, bound.bundle_id.as_deref())
        || crate::privacy::Blocklist::is_blocked(&bound.app_name, blocklist)
        || crate::privacy::Blocklist::is_context_blocked(
            bound.url.as_deref(),
            Some(&bound.window_title),
            blocklist,
        )
    {
        return Err("Source origin is not permitted".into());
    }
    Ok(Some(evidence))
}

pub(super) fn origin_digest_value(record: &MemoryRecord, hash: &str) -> Result<Value, String> {
    let raw: Value =
        serde_json::from_str(&record.raw_evidence).map_err(|_| "Invalid source metadata")?;
    Ok(json!(origin(record, &raw, hash)?))
}

/// Called only at fresh host capture construction, before any merge.
pub(crate) fn stamp_current_source_origin(record: &mut MemoryRecord) {
    if record_has_merged_source(record) {
        return;
    }
    let Ok(Some((mut raw, evidence))) = current(record) else {
        return;
    };
    // Never repair a malformed existing binding by guessing a new origin.
    if raw.get(KEY).is_some() {
        return;
    }
    let bound = parent_origin(record, &evidence.source_sha256);
    if !origin_is_bounded(&bound) {
        return;
    }
    raw[KEY] = json!(bound);
    record.raw_evidence = raw.to_string();
}

/// Preserve the identity of the input whose exact current envelope survived.
/// No historical snapshot is upgraded to a currently authenticated source.
pub(crate) fn preserve_merged_source_origin(
    existing: &MemoryRecord,
    incoming: &MemoryRecord,
    merged: &mut MemoryRecord,
) {
    let Ok(mut raw) = serde_json::from_str::<Value>(&merged.raw_evidence) else {
        return;
    };
    let Some(object) = raw.as_object_mut() else {
        return;
    };
    object.remove(KEY);
    let current_marker = object.get("source_evidence").cloned();
    if let Some(marker) = current_marker {
        for input in [incoming, existing] {
            if let Ok(Some((input_raw, evidence))) = current(input) {
                if input_raw.get("source_evidence") == Some(&marker) {
                    if let Ok(bound) = origin(input, &input_raw, &evidence.source_sha256) {
                        raw[KEY] = json!(bound);
                    }
                    // An unknown incoming origin cannot fall back to an older
                    // equal-looking snapshot's origin.
                    break;
                }
            }
        }
    }
    merged.raw_evidence = raw.to_string();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn captured(app: &str, title: &str, text: &str) -> MemoryRecord {
        let mut row = MemoryRecord {
            id: format!("{app}-source"),
            app_name: app.into(),
            bundle_id: Some(format!("test.{app}")),
            window_title: title.into(),
            clean_text: text.into(),
            timestamp: 1000,
            timestamp_start: 1000,
            timestamp_end: 1000,
            ..Default::default()
        };
        super::super::seed_test_source(&mut row);
        row
    }
    fn merge(existing: &MemoryRecord, incoming: &MemoryRecord) -> MemoryRecord {
        let mut merged = incoming.clone();
        merged.is_consolidated = true;
        merged.consolidated_from = vec![existing.id.clone()];
        let mut raw: Value = serde_json::from_str(&merged.raw_evidence).unwrap();
        raw["source_evidence_history"] =
            json!([
                serde_json::from_str::<Value>(&existing.raw_evidence).unwrap()["source_evidence"]
            ]);
        merged.raw_evidence = raw.to_string();
        preserve_merged_source_origin(existing, incoming, &mut merged);
        merged
    }
    #[test]
    fn unbound_screen_text_cannot_be_promoted_to_foreground_source() {
        let mut record = captured("Messages", "Chat", "Screen text mentions draft.md.");
        let mut raw: Value = serde_json::from_str(&record.raw_evidence).unwrap();
        raw["source_scope"] = json!("screen_unbound_v1");
        record.raw_evidence = raw.to_string();
        assert!(current_source_evidence(&record).is_err());
        assert!(authorized_current_evidence(&record, &[]).is_err());
        assert!(super::super::host_source(&record).is_err());
    }

    #[test]
    fn legacy_full_display_sources_are_not_foreground_evidence_but_ax_is() {
        let original = captured("Messages", "Chat", "A retained screen statement.");
        for kind in ["ocr", "visual_capture"] {
            let mut record = original.clone();
            let mut raw: Value = serde_json::from_str(&record.raw_evidence).unwrap();
            raw["source_kind"] = json!(kind);
            record.raw_evidence = raw.to_string();
            assert!(current_source_evidence(&record).is_err(), "{kind}");
            assert!(authorized_current_evidence(&record, &[]).is_err(), "{kind}");
            assert!(super::super::host_source(&record).is_err(), "{kind}");
        }
        let mut ax = original;
        let mut raw: Value = serde_json::from_str(&ax.raw_evidence).unwrap();
        raw["source_kind"] = json!("ax");
        ax.raw_evidence = raw.to_string();
        assert!(current_source_evidence(&ax).unwrap().is_some());
        assert!(authorized_current_evidence(&ax, &[]).unwrap().is_some());
    }

    #[test]
    fn current_origin_never_authorizes_history_or_inherited_identity() {
        let old = captured("Terminal", "Private launch", "SECRET terminal statement.");
        let incoming = captured("Editor", "Public parser", "Keep the parser tests.");
        let merged = merge(&old, &incoming);
        let raw_before = merged.raw_evidence.clone();
        let evidence = authorized_current_evidence(&merged, &["Terminal".into()])
            .unwrap()
            .unwrap();
        assert!(evidence
            .statements
            .iter()
            .all(|s| !s.quote.contains("SECRET")));
        assert_eq!(merged.raw_evidence, raw_before, "history stays stored");
        assert!(authorized_current_evidence(&merged, &["Editor".into()]).is_err());
        let mut inherited = merged.clone();
        inherited.window_title = "An inherited unrelated title".into();
        assert!(current_source_evidence(&inherited).is_err());
        assert!(authorized_current_evidence(&inherited, &[])
            .unwrap()
            .is_some());
        assert!(authorized_current_evidence(&inherited, &["Public parser".into()]).is_err());
    }
    #[test]
    fn merge_without_new_envelope_preserves_old_origin_and_unknown_refuses() {
        let mut old = captured("Terminal", "Public title", "Original terminal source.");
        old.url = Some("https://private.example/launch".into());
        let mut raw: Value = serde_json::from_str(&old.raw_evidence).unwrap();
        raw.as_object_mut().unwrap().remove(KEY);
        old.raw_evidence = raw.to_string();
        stamp_current_source_origin(&mut old);
        let incoming = MemoryRecord {
            app_name: "Editor".into(),
            ..Default::default()
        };
        let mut merged = incoming.clone();
        merged.is_consolidated = true;
        merged.raw_evidence = old.raw_evidence.clone();
        preserve_merged_source_origin(&old, &incoming, &mut merged);
        assert!(authorized_current_evidence(&merged, &[]).unwrap().is_some());
        for blocked in ["Terminal", "private.example"] {
            assert!(authorized_current_evidence(&merged, &[blocked.into()]).is_err());
        }
        let mut raw: Value = serde_json::from_str(&merged.raw_evidence).unwrap();
        raw.as_object_mut().unwrap().remove(KEY);
        merged.raw_evidence = raw.to_string();
        stamp_current_source_origin(&mut merged);
        assert!(authorized_current_evidence(&merged, &[]).is_err());
        assert!(current_source_evidence(&merged).is_err());
    }
    #[test]
    fn equal_hash_unknown_incoming_cannot_borrow_existing_binding() {
        let old = captured("Terminal", "Old", "Same exact text.");
        let mut incoming = captured("Editor", "New", "Same exact text.");
        incoming.is_consolidated = true;
        let mut raw: Value = serde_json::from_str(&incoming.raw_evidence).unwrap();
        raw.as_object_mut().unwrap().remove(KEY);
        incoming.raw_evidence = raw.to_string();
        let merged = merge(&old, &incoming);
        assert!(authorized_current_evidence(&merged, &[]).is_err());
    }
    #[test]
    fn origin_metadata_has_bounded_storage_and_typical_cost() {
        let record = captured("Editor", "Public parser", "Keep parser tests.");
        let raw: Value = serde_json::from_str(&record.raw_evidence).unwrap();
        assert_eq!(raw[KEY].to_string().len(), 184);
        for (field, limit) in [
            ("app_name", 1024),
            ("bundle_id", 1024),
            ("window_title", 4096),
            ("url", 8192),
        ] {
            let mut oversized = record.clone();
            let mut raw: Value = serde_json::from_str(&oversized.raw_evidence).unwrap();
            raw.as_object_mut().unwrap().remove(KEY);
            match field {
                "app_name" => oversized.app_name = "x".repeat(limit + 1),
                "bundle_id" => oversized.bundle_id = Some("x".repeat(limit + 1)),
                "window_title" => oversized.window_title = "x".repeat(limit + 1),
                _ => oversized.url = Some("x".repeat(limit + 1)),
            }
            oversized.raw_evidence = raw.to_string();
            stamp_current_source_origin(&mut oversized);
            let after: Value = serde_json::from_str(&oversized.raw_evidence).unwrap();
            assert!(
                after.get(KEY).is_none(),
                "oversized binding must not be persisted"
            );
            assert!(current_source_evidence(&oversized).is_err(), "{field}");
        }
    }
    #[tokio::test]
    async fn stored_merged_sources_recheck_original_policy_and_never_use_verbatim_to_bypass_it() {
        use crate::{
            storage::{StateStore, Store, VerbatimEntry},
            AppState,
        };
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store_path = path.clone();
        let store = Arc::new(
            tokio::task::spawn_blocking(move || Store::new(&store_path).unwrap())
                .await
                .unwrap(),
        );
        let state_path = path.clone();
        let states = Arc::new(
            tokio::task::spawn_blocking(move || StateStore::new(&state_path).unwrap())
                .await
                .unwrap(),
        );
        let state = AppState::new(
            path,
            crate::config::Config::default(),
            store.clone(),
            states,
            crate::graph::GraphStore::new(store.clone()),
            None,
        );
        let old = captured("Terminal", "Private launch", "SECRET terminal statement.");
        let incoming = captured("Editor", "Public parser", "Keep parser tests.");
        let mut bound = merge(&old, &incoming);
        bound.id = "bound-current".into();
        let mut unknown = bound.clone();
        unknown.id = "unknown-current".into();
        let mut raw: Value = serde_json::from_str(&unknown.raw_evidence).unwrap();
        raw.as_object_mut().unwrap().remove(KEY);
        unknown.raw_evidence = raw.to_string();
        let mut no_host = unknown.clone();
        no_host.id = "unknown-verbatim".into();
        no_host.raw_evidence = "{}".into();
        let mut screen = incoming.clone();
        screen.id = "screen-unbound".into();
        screen.raw_evidence = json!({"source_scope":"screen_unbound_v1"}).to_string();
        let mut ordinary = incoming.clone();
        ordinary.id = "ordinary-verbatim".into();
        ordinary.raw_evidence = "{}".into();
        state.config.write().verbatim.enabled = true;
        store
            .add_batch_preserving_ids(&[bound, unknown, no_host, screen, ordinary])
            .await
            .unwrap();
        store
            .put_verbatim(&[
                VerbatimEntry {
                    memory_id: "unknown-verbatim".into(),
                    text: "SECRET old source".into(),
                    captured_at: 1000,
                },
                VerbatimEntry {
                    memory_id: "screen-unbound".into(),
                    text: "Unbound screen text".into(),
                    captured_at: 1000,
                },
                VerbatimEntry {
                    memory_id: "ordinary-verbatim".into(),
                    text: "Current permitted source".into(),
                    captured_at: 1000,
                },
            ])
            .await
            .unwrap();
        state.config.write().blocklist = vec!["Terminal".into()];
        let stamp = state.privacy_policy.snapshot().unwrap();
        assert!(
            super::super::resolve_state(&state, "bound-current", &stamp, 2000)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            super::super::resolve_state(&state, "ordinary-verbatim", &stamp, 2000)
                .await
                .unwrap()
                .is_some()
        );
        for id in ["unknown-current", "unknown-verbatim", "screen-unbound"] {
            assert!(super::super::resolve_state(&state, id, &stamp, 2000)
                .await
                .unwrap()
                .is_none());
        }
        state.config.write().blocklist = vec!["Public parser".into()];
        assert!(
            super::super::resolve_state(&state, "bound-current", &stamp, 2000)
                .await
                .unwrap()
                .is_none()
        );
        let retained = store
            .get_memory_by_id("bound-current")
            .await
            .unwrap()
            .unwrap();
        assert!(retained.raw_evidence.contains("SECRET terminal statement"));
    }
}
