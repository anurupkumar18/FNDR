use super::*;

async fn fixture() -> (tempfile::TempDir, Store, MemoryRecord) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let store = tokio::task::spawn_blocking(move || Store::new(&path).map_err(|e| e.to_string()))
        .await
        .unwrap()
        .unwrap();
    let row = MemoryRecord {
        id: "observed-parent".into(), timestamp: 100, app_name: "Preview".into(),
        window_title: "synthetic-paper".into(), source_type: "screen".into(),
        raw_evidence: serde_json::json!({"observed_targets":[{
            "version":1,"observation_id":"00000000-0000-4000-8000-000000000009",
            "observed_at_ms":100,"acquisition":"ax_document","app_name":"Preview",
            "target":{"kind":"file_path","value":"/synthetic/paper.pdf","policy_path":"/synthetic/paper.pdf"}
        }]}).to_string(), ..Default::default()
    };
    store
        .add_batch_preserving_ids(&[row.clone()])
        .await
        .unwrap();
    store.index_observations_after_commit(&row).await.unwrap();
    (dir, store, row)
}

#[tokio::test]
async fn all_parent_erasure_routes_remove_observation_membership() {
    for route in 0..5 {
        let (_dir, store, row) = fixture().await;
        assert_eq!(
            store
                .observed_target_candidates(100, 101, None, 10)
                .await
                .unwrap()
                .hits
                .len(),
            1
        );
        match route {
            0 => {
                store.delete_memory_by_id(&row.id).await.unwrap();
            }
            1 => {
                store
                    .delete_memories_by_domain("synthetic-paper")
                    .await
                    .unwrap();
            }
            2 => {
                store
                    .delete_memories_by_source_type("screen")
                    .await
                    .unwrap();
            }
            3 => {
                store.delete_older_than(1).await.unwrap();
            }
            _ => {
                store.delete_all().await.unwrap();
            }
        }
        assert!(
            store
                .observed_target_candidates(100, 101, None, 10)
                .await
                .unwrap()
                .hits
                .is_empty(),
            "route {route}"
        );
        assert!(store.get_memory_by_id(&row.id).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn unknown_index_cleanup_failure_keeps_parent_for_retry() {
    let (_dir, mut store, row) = fixture().await;
    store.observation_index = None;
    store.observation_index_known_absent = false;
    assert!(store.delete_memory_by_id(&row.id).await.is_err());
    assert!(store.get_memory_by_id(&row.id).await.unwrap().is_some());
    assert!(store.delete_all().await.is_err());
    assert!(store.get_memory_by_id(&row.id).await.unwrap().is_some());
}

#[tokio::test]
async fn queued_capture_rechecks_original_policy_after_writer_admission() {
    let (_dir, store, mut row) = fixture().await;
    row.id = "queued".into();
    row.clean_text =
        "A sufficiently specific retained source observation for queued capture".into();
    row.text = row.clean_text.clone();
    row.display_summary = row.clean_text.clone();
    let policy = crate::privacy::policy::PolicyRuntime::default();
    let stamp = policy.snapshot().unwrap();
    let guard = store.write_admission.lock().await;
    let batch = [row.clone()];
    let write = store.add_batch_if_admitted(&batch, |_| policy.is_current(&stamp));
    tokio::pin!(write);
    tokio::select! {
        result = &mut write => panic!("writer bypassed gate: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    policy.commit(|| true);
    policy.commit(|| true);
    drop(guard);
    assert_eq!(write.await.unwrap(), 0);
    assert!(store.get_memory_by_id(&row.id).await.unwrap().is_none());
}

#[tokio::test]
async fn capture_returns_only_exact_admitted_ids_after_deduplication() {
    let (_dir, store, mut allowed) = fixture().await;
    allowed.id = "admitted".into();
    allowed.clean_text =
        "Reviewed parser regression coverage for retained native document paths.".into();
    allowed.text = allowed.clean_text.clone();
    allowed.display_summary = allowed.clean_text.clone();
    let mut duplicate = allowed.clone();
    duplicate.id = "duplicate".into();
    let mut denied = allowed.clone();
    denied.id = "denied".into();
    denied.window_title = "Unrelated forbidden document".into();
    denied.clean_text = "A different private source rejected at final capture admission.".into();
    denied.text = denied.clean_text.clone();
    denied.display_summary = denied.clean_text.clone();
    let rows = [allowed, duplicate, denied];
    let ids = store
        .add_batch_ids_if_admitted(&rows, |row| row.id != "denied")
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    assert_ne!(ids[0], "denied");
    let candidates = rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
    let landed = store.persisted_memory_ids(&candidates).await.unwrap();
    assert_eq!(landed, ids.into_iter().collect());
}
