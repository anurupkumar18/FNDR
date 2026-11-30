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
    for (id, app, title, evidence, summary) in cases {
        let row = MemoryRecord {
            id: id.into(),
            timestamp: now - 1000,
            app_name: app.into(),
            window_title: title.into(),
            clean_text: evidence.into(),
            snippet: evidence.into(),
            display_summary: summary.into(),
            memory_context: summary.into(),
            raw_evidence: r#"{"source_kind":"synthetic_qualification"}"#.into(),
            enrichment_status: "pending".into(),
            ..Default::default()
        };
        store
            .add_batch_preserving_ids(&[row.clone()])
            .await
            .map_err(|e| e.to_string())?;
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
        .await?;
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
        assert!(
            matches!(outcome, MemoryReviewOutcome::Reviewed { .. }),
            "{id} did not review"
        );
        assert_ne!(
            after.display_summary, summary,
            "{id} did not change weak summary"
        );
        if id == "review-draft-001" {
            let combined =
                format!("{} {}", after.display_summary, after.memory_context).to_lowercase();
            for phrase in gold["expected"]["must_mention"].as_array().unwrap() {
                assert!(
                    combined.contains(&phrase.as_str().unwrap().to_lowercase()),
                    "gold phrase missing: {phrase}"
                );
            }
            for phrase in gold["expected"]["must_not"].as_array().unwrap() {
                assert!(
                    !combined.contains(&phrase.as_str().unwrap().to_lowercase()),
                    "gold forbidden phrase: {phrase}"
                );
            }
        }
        assert_eq!(after.clean_text, evidence, "source text changed");
        let raw: serde_json::Value = serde_json::from_str(&after.raw_evidence)?;
        assert_eq!(raw["source_kind"], "synthetic_qualification");
        assert_eq!(
            raw["review_history"][0]["previous"]["display_summary"],
            summary
        );
        assert_eq!(
            after.embedding_text,
            compose_memory_embedding_document(&after, None).primary_text
        );
        let document = compose_memory_embedding_document(&after, None);
        let manifest =
            read_embedding_manifest(&after.raw_evidence).ok_or("missing embedding manifest")?;
        for role in [EmbeddingRole::Primary, EmbeddingRole::Snippet] {
            assert!(
                manifest
                    .statuses
                    .iter()
                    .any(|item| item.role == role && item.status == EmbeddingStatus::Ready),
                "embedding role not ready: {role:?}"
            );
            assert!(
                manifest.contracts.iter().any(|item| item.role == role
                    && item.model_id == embedder.contract().model_id
                    && item.dimension == embedder.contract().dimensions),
                "embedding contract mismatch: {role:?}"
            );
            assert!(
                document
                    .source_hashes()
                    .iter()
                    .filter(|item| item.role == role)
                    .all(|expected| manifest.source_hashes.contains(expected)),
                "embedding source hash mismatch: {role:?}"
            );
        }
        assert_eq!(after.embedding.len(), 384);
        assert!(after.embedding.iter().any(|v| *v != 0.0));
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
    assert!(matches!(refusal, MemoryReviewOutcome::Skipped { .. }));
    let retained = store
        .get_memories_by_ids(&[empty.id.clone()])
        .await
        .map_err(|e| e.to_string())?
        .remove(&empty.id)
        .ok_or("lost refusal")?;
    assert_eq!(retained.display_summary, empty.display_summary);
    engine.shutdown();
    println!("qualification_complete synthetic=true human_quality_scored=false");
    Ok(())
}
