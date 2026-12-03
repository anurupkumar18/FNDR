//! Real-model review of frozen synthetic records in a disposable profile.
//! Usage: FNDR_EMBED_MODEL_DIR=... cargo run --example review_real_qualification -- MODELS_DIRECTORY

use fndr_lib::embedding::{Embedder, EmbeddingBackend};
use fndr_lib::inference::{foundation, InferenceEngine};
use fndr_lib::memory_embedding_document::{
    compose_memory_embedding_document, read_embedding_manifest, EmbeddingRole, EmbeddingStatus,
};
use fndr_lib::memory_review::{
    review_one_memory, InferenceReviewProvider, MemoryReviewJob, MemoryReviewOutcome,
};
use fndr_lib::storage::{MemoryRecord, Store};
use std::{path::Path, sync::Arc};

type Error = Box<dyn std::error::Error + Send + Sync>;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Error> {
    let models = std::env::args().nth(1).ok_or("models directory required")?;
    let models = Path::new(&models).canonicalize()?;
    let profile = tempfile::tempdir()?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&models, profile.path().join("models"))?;
    foundation::write_setting(profile.path(), false)?;
    let path = profile.path().to_path_buf();
    let store =
        tokio::task::spawn_blocking(move || Store::new(&path).map_err(|e| e.to_string())).await??;
    let embedder = Embedder::new()?;
    if embedder.backend() != EmbeddingBackend::Real {
        return Err("real embedding backend required".into());
    }
    let engine = Arc::new(
        InferenceEngine::new(Some(profile.path().into()), Some("qwen3-vl-2b".into())).await?,
    );
    let provider = InferenceReviewProvider::new(engine.clone());
    let gold: serde_json::Value =
        serde_json::from_str(include_str!("../tests/fixtures/gold/v0/review-draft.jsonl").trim())?;
    let guard = include_str!("../tests/fixtures/gold/v0/guard.jsonl")
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut cases = vec![(
        gold["id"].as_str().unwrap(),
        "Terminal",
        "cargo test",
        gold["evidence"].as_str().unwrap(),
        gold["before"]["display_summary"].as_str().unwrap(),
    )];
    for wanted in ["h-001", "h-003"] {
        let row = guard
            .iter()
            .find(|value| value["id"] == wanted)
            .ok_or("missing frozen case")?;
        cases.push((
            wanted,
            row["app"].as_str().unwrap(),
            row["window_title"].as_str().unwrap(),
            row["evidence"].as_str().unwrap(),
            "Screen capture",
        ));
    }
    let now = chrono::Utc::now().timestamp_millis();
    let mut failures = Vec::new();
    let mut fixture_issues = Vec::new();
    for (id, app, title, evidence, summary) in cases {
        let source_evidence =
            fndr_lib::inference::extraction_evidence::source_observations_from_ocr(evidence, app)
                .ok_or_else(|| format!("{id}: host could not retain exact source quotes"))?;
        let source_snapshot = serde_json::to_value(&source_evidence)?;
        let raw_evidence = serde_json::json!({"source_kind":"synthetic_qualification", "source_evidence": source_snapshot.clone()}).to_string();
        let row = MemoryRecord {
            id: id.into(),
            timestamp: now - 1000,
            app_name: app.into(),
            window_title: title.into(),
            clean_text: evidence.into(),
            snippet: evidence.into(),
            display_summary: summary.into(),
            memory_context: summary.into(),
            raw_evidence,
            enrichment_status: "pending".into(),
            ..Default::default()
        };
        store
            .add_batch_preserving_ids(&[row.clone()])
            .await
            .map_err(|e| e.to_string())?;
        let persisted_before = store
            .get_memories_by_ids(&[id.into()])
            .await
            .map_err(|error| error.to_string())?
            .remove(id)
            .ok_or("missing persisted source")?;
        let source_input =
            fndr_lib::memory_review::ReviewInput::from_record(&persisted_before, Vec::new());
        println!(
            "qualification_source_input {}",
            serde_json::json!({"id":id,"text":source_input.clean_text})
        );
        let outcome = review_one_memory(
            &store,
            &provider,
            Some(&embedder),
            &MemoryReviewJob {
                memory_id: id.into(),
                day_bucket: row.day_bucket.clone(),
                enqueued_at_ms: now,
            },
            now,
        )
        .await;
        let after = store
            .get_memories_by_ids(&[id.into()])
            .await
            .map_err(|e| e.to_string())?
            .remove(id)
            .ok_or("lost record")?;
        println!(
            "case={id} outcome={outcome:?} before={summary:?} after={:?} context={:?}",
            after.display_summary, after.memory_context
        );
        let reviewed = matches!(outcome, Ok(MemoryReviewOutcome::Reviewed { .. }));
        if !reviewed {
            failures.push(format!("{id}: review outcome {outcome:?}"));
        }
        // clean_text is a compacted derived cache, not the retained source.
        // Compare actual host identity and the exact source snapshot below.
        if after.id != persisted_before.id
            || after.app_name != persisted_before.app_name
            || after.window_title != persisted_before.window_title
            || after.url != persisted_before.url
            || after.timestamp != persisted_before.timestamp
            || after.source_type != persisted_before.source_type
        {
            failures.push(format!("{id}: source identity changed"));
        }
        let raw: serde_json::Value = serde_json::from_str(&after.raw_evidence)?;
        if raw["source_evidence"] != source_snapshot {
            failures.push(format!("{id}: host source quotes changed"));
        }
        if raw["source_kind"] != "synthetic_qualification" {
            failures.push(format!("{id}: source provenance changed"));
        }
        if !reviewed {
            if after.display_summary != summary || after.memory_context != summary {
                failures.push(format!("{id}: refused review changed original description"));
            }
            continue;
        }
        if after.display_summary == summary {
            failures.push(format!("{id}: weak summary did not change"));
        }
        let expected = if id == "review-draft-001" {
            &gold["expected"]
        } else {
            &guard.iter().find(|value| value["id"] == id).unwrap()["expected"]
        };
        let combined = format!("{} {}", after.display_summary, after.memory_context).to_lowercase();
        for phrase in expected["must_mention"].as_array().unwrap() {
            if !combined.contains(&phrase.as_str().unwrap().to_lowercase()) {
                fixture_issues.push(format!("{id}: draft expected phrase absent: {phrase}"));
            }
        }
        for phrase in expected["must_not"].as_array().unwrap() {
            let word = phrase.as_str().unwrap().to_lowercase();
            if combined.contains(&word) {
                let ambiguous = evidence.to_lowercase().contains(&word);
                fixture_issues.push(format!(
                    "{id}: draft forbidden phrase present: {phrase}; also in source={ambiguous}"
                ));
            }
        }
        if raw["review_history"][0]["previous"]["display_summary"] != summary {
            failures.push(format!("{id}: prior description missing from history"));
        }
        let document = compose_memory_embedding_document(&after, None);
        if after.embedding_text != document.primary_text {
            failures.push(format!("{id}: embedding document mismatch"));
        }
        match read_embedding_manifest(&after.raw_evidence) {
            Some(manifest) => {
                for role in [EmbeddingRole::Primary, EmbeddingRole::Snippet] {
                    if !manifest
                        .statuses
                        .iter()
                        .any(|item| item.role == role && item.status == EmbeddingStatus::Ready)
                    {
                        failures.push(format!("{id}: embedding role not ready: {role:?}"));
                    }
                    if !manifest.contracts.iter().any(|item| {
                        item.role == role
                            && item.model_id == embedder.contract().model_id
                            && item.dimension == embedder.contract().dimensions
                    }) {
                        failures.push(format!("{id}: embedding contract mismatch: {role:?}"));
                    }
                    if !document
                        .source_hashes()
                        .iter()
                        .filter(|item| item.role == role)
                        .all(|expected| manifest.source_hashes.contains(expected))
                    {
                        failures.push(format!("{id}: embedding source hash mismatch: {role:?}"));
                    }
                }
            }
            None => failures.push(format!("{id}: missing embedding manifest")),
        }
        if after.embedding.len() != 384 || !after.embedding.iter().any(|v| *v != 0.0) {
            failures.push(format!("{id}: invalid primary vector"));
        }
    }
    let frozen_empty = include_str!("../tests/fixtures/gold/v0/extraction.jsonl")
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|row| row["id"] == "g-047")
        .ok_or("missing frozen refusal")?;
    let empty = MemoryRecord {
        id: frozen_empty["id"].as_str().unwrap().into(),
        timestamp: now,
        app_name: frozen_empty["app"].as_str().unwrap().into(),
        window_title: frozen_empty["window_title"].as_str().unwrap().into(),
        clean_text: frozen_empty["evidence"].as_str().unwrap().into(),
        display_summary: "Screen capture".into(),
        ..Default::default()
    };
    store
        .add_batch_preserving_ids(&[empty.clone()])
        .await
        .map_err(|e| e.to_string())?;
    let refusal = review_one_memory(
        &store,
        &provider,
        Some(&embedder),
        &MemoryReviewJob {
            memory_id: empty.id.clone(),
            day_bucket: empty.day_bucket.clone(),
            enqueued_at_ms: now,
        },
        now,
    )
    .await?;
    println!("case={} outcome={refusal:?}", empty.id);
    if !matches!(refusal, MemoryReviewOutcome::Skipped { .. }) {
        failures.push(format!("{}: no-source case was not refused", empty.id));
    }
    let retained = store
        .get_memories_by_ids(&[empty.id.clone()])
        .await
        .map_err(|e| e.to_string())?
        .remove(&empty.id)
        .ok_or("lost refusal")?;
    if retained.display_summary != empty.display_summary {
        failures.push("refusal changed original description".into());
    }
    engine.shutdown();
    for issue in &fixture_issues {
        println!("fixture_term_issue={issue}");
    }
    for issue in &failures {
        eprintln!("contract_failure={issue}");
    }
    println!("qualification_complete synthetic=true human_quality_scored=false fixture_term_issues={} contract_failures={}", fixture_issues.len(), failures.len());
    if failures.is_empty() {
        Ok(())
    } else {
        Err("real review qualification failed".into())
    }
}
