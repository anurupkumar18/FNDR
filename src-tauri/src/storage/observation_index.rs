//! Rebuildable lookup of native observation identities. The parent memory is
//! authoritative; callers must rehydrate and authorize it before using a hit.

use arrow_array::{Int64Array, RecordBatch, RecordBatchIterator, RecordBatchReader, StringArray};
use arrow_schema::{ArrowError, DataType, Field, Schema};
use futures::TryStreamExt;
use lancedb::query::{ExecutableQuery, QueryBase};
use lancedb::{
    table::{CompactionOptions, OptimizeAction},
    Table,
};
use std::path::Path;
use std::sync::Arc;

use crate::storage::MemoryRecord;

const TABLE: &str = "native_observations_v1";
const MAX_CANDIDATES: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObservationIndexHit {
    pub observation_id: String,
    pub parent_id: String,
    pub observed_at_ms: i64,
    pub app_name: String,
}

#[derive(Debug)]
pub(crate) struct ObservationCandidates {
    pub hits: Vec<ObservationIndexHit>,
    /// Always incomplete until a full scan and mutation catch-up are proven.
    pub coverage: ObservationCoverage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObservationCoverage {
    Incomplete,
}

pub(crate) struct ObservationIndex {
    table: Table,
}

fn schema() -> Schema {
    Schema::new(vec![
        Field::new("observation_id", DataType::Utf8, false),
        Field::new("parent_id", DataType::Utf8, false),
        Field::new("observed_at_ms", DataType::Int64, false),
        Field::new("app_name", DataType::Utf8, false),
    ])
}

impl ObservationIndex {
    pub(crate) async fn open(data_dir: &Path) -> Result<Self, String> {
        let uri = data_dir.join("lancedb");
        let db = lancedb::connect(&uri.to_string_lossy())
            .execute()
            .await
            .map_err(|e| e.to_string())?;
        let names = db
            .table_names()
            .execute()
            .await
            .map_err(|e| e.to_string())?;
        let table = if names.iter().any(|name| name == TABLE) {
            db.open_table(TABLE)
                .execute()
                .await
                .map_err(|e| e.to_string())?
        } else {
            let empty = RecordBatchIterator::new(
                std::iter::empty::<Result<RecordBatch, ArrowError>>(),
                Arc::new(schema()),
            );
            match db
                .create_table(TABLE, Box::new(empty) as Box<dyn RecordBatchReader + Send>)
                .execute()
                .await
            {
                Ok(table) => table,
                Err(_) => db
                    .open_table(TABLE)
                    .execute()
                    .await
                    .map_err(|e| e.to_string())?,
            }
        };
        Ok(Self { table })
    }

    /// Index only an already-committed authoritative parent. A failed update
    /// leaves coverage incomplete; it must never fail the parent write.
    pub(crate) async fn upsert_parent(&self, parent: &MemoryRecord) -> Result<(), String> {
        let targets: Vec<_> =
            crate::capture::observed_targets::read_observations(&parent.raw_evidence)?
                .into_iter()
                .filter(|item| crate::capture::observed_targets::observation_permitted(item, &[]))
                .collect();
        if targets.is_empty() || parent.id.is_empty() || parent.is_soft_deleted {
            return Ok(());
        }
        let count = targets.len();
        let batch = RecordBatch::try_new(
            Arc::new(schema()),
            vec![
                Arc::new(StringArray::from(
                    targets
                        .iter()
                        .map(|item| item.observation_id.as_str())
                        .collect::<Vec<_>>(),
                )),
                Arc::new(StringArray::from(vec![parent.id.as_str(); count])),
                Arc::new(Int64Array::from(
                    targets
                        .iter()
                        .map(|item| item.observed_at_ms)
                        .collect::<Vec<_>>(),
                )),
                Arc::new(StringArray::from(
                    targets
                        .iter()
                        .map(|item| item.app_name.as_deref().unwrap_or(""))
                        .collect::<Vec<_>>(),
                )),
            ],
        )
        .map_err(|e| e.to_string())?;
        let iter = RecordBatchIterator::new(vec![Ok(batch)], Arc::new(schema()));
        let mut merge = self.table.merge_insert(&["observation_id"]);
        merge
            .when_matched_update_all(None)
            .when_not_matched_insert_all();
        merge
            .execute(Box::new(iter) as Box<dyn RecordBatchReader + Send>)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) async fn remove_parents(&self, ids: &[String]) -> Result<(), String> {
        for chunk in ids.chunks(64) {
            let values = chunk
                .iter()
                .map(|id| format!("'{}'", id.replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(",");
            if !values.is_empty() {
                let predicate = format!("parent_id IN ({values})");
                if self
                    .table
                    .count_rows(Some(predicate.clone()))
                    .await
                    .map_err(|error| error.to_string())?
                    != 0
                {
                    self.table
                        .delete(&predicate)
                        .await
                        .map_err(|error| error.to_string())?;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn compact_and_prune(&self, older_than_days: i64) -> Result<(), String> {
        self.table
            .optimize(OptimizeAction::Compact {
                options: CompactionOptions::default(),
                remap_options: None,
            })
            .await
            .map_err(|e| e.to_string())?;
        self.table
            .optimize(OptimizeAction::Prune {
                older_than: Some(chrono::Duration::days(older_than_days)),
                delete_unverified: Some(true),
                error_if_tagged_old_versions: Some(false),
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) async fn clear(&self) -> Result<(), String> {
        self.table
            .delete("true")
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Candidates only: a caller must resolve each current parent and verify
    /// the UUID/time and target authorization. Coverage is always incomplete
    /// until a reconciled rebuild and concurrent mutation catch-up are added.
    pub(crate) async fn candidates(
        &self,
        start_ms: i64,
        end_ms: i64,
        app: Option<&str>,
        limit: usize,
    ) -> Result<ObservationCandidates, String> {
        if start_ms >= end_ms || limit == 0 {
            return Ok(ObservationCandidates {
                hits: Vec::new(),
                coverage: ObservationCoverage::Incomplete,
            });
        }
        let mut parts = Vec::new();
        if start_ms != i64::MIN {
            parts.push(format!("observed_at_ms >= {start_ms}"));
        }
        if end_ms != i64::MAX {
            parts.push(format!("observed_at_ms < {end_ms}"));
        }
        let mut filter = if parts.is_empty() {
            "observed_at_ms > 0".to_owned()
        } else {
            parts.join(" AND ")
        };
        if let Some(app) = app {
            filter.push_str(&format!(" AND app_name = '{}'", app.replace('\'', "''")));
        }
        let batches: Vec<RecordBatch> = self
            .table
            .query()
            .only_if(filter)
            .limit(limit.min(MAX_CANDIDATES))
            .execute()
            .await
            .map_err(|e| e.to_string())?
            .try_collect()
            .await
            .map_err(|e| e.to_string())?;
        let mut hits = Vec::new();
        for batch in batches {
            let strings = |name: &str| {
                batch
                    .column_by_name(name)
                    .and_then(|col| col.as_any().downcast_ref::<StringArray>())
            };
            let ids = strings("observation_id").ok_or("missing observation ID")?;
            let parents = strings("parent_id").ok_or("missing parent ID")?;
            let apps = strings("app_name").ok_or("missing app")?;
            let times = batch
                .column_by_name("observed_at_ms")
                .and_then(|col| col.as_any().downcast_ref::<Int64Array>())
                .ok_or("missing observation time")?;
            for row in 0..batch.num_rows() {
                hits.push(ObservationIndexHit {
                    observation_id: ids.value(row).into(),
                    parent_id: parents.value(row).into(),
                    observed_at_ms: times.value(row),
                    app_name: apps.value(row).into(),
                });
            }
        }
        hits.sort_by(|a, b| {
            b.observed_at_ms
                .cmp(&a.observed_at_ms)
                .then(a.observation_id.cmp(&b.observation_id))
        });
        Ok(ObservationCandidates {
            hits,
            coverage: ObservationCoverage::Incomplete,
        })
    }
}

/// Verified against a current permitted parent. This establishes only the
/// original native target observation; it does not bind screenshot or bytes.
pub(crate) struct ResolvedObservation {
    pub parent: MemoryRecord,
    pub observation: crate::capture::observed_targets::ObservedTarget,
}

impl crate::storage::Store {
    /// A bounded best-effort rebuild page. Concurrent edits can shift offsets,
    /// so neither a short page nor this operation proves complete coverage.
    pub(crate) async fn rebuild_observation_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<usize, String> {
        let rows = self
            .scan_review_rows(i64::MIN, i64::MAX, offset, limit.min(64))
            .await
            .map_err(|e| e.to_string())?;
        let count = rows.len();
        for row in rows {
            self.index_observations_after_commit(&row).await?;
        }
        Ok(count)
    }

    /// Rehydrate candidates after the index query. A stale index row cannot
    /// authorize a target and no path from the index is trusted.
    pub(crate) async fn resolve_observed_targets(
        &self,
        start_ms: i64,
        end_ms: i64,
        app: Option<&str>,
        limit: usize,
        blocklist: &[String],
    ) -> Result<(Vec<ResolvedObservation>, ObservationCoverage), String> {
        let candidates = self
            .observed_target_candidates(start_ms, end_ms, app, limit)
            .await?;
        let ids: Vec<String> = candidates
            .hits
            .iter()
            .map(|hit| hit.parent_id.clone())
            .collect();
        let parents = self
            .get_memories_by_ids(&ids)
            .await
            .map_err(|e| e.to_string())?;
        let mut resolved = Vec::new();
        for hit in candidates.hits {
            let Some(parent) = parents.get(&hit.parent_id) else {
                continue;
            };
            if !crate::context_runtime::retrieve::memory_is_permitted(parent, blocklist) {
                continue;
            }
            let Ok(observations) =
                crate::capture::observed_targets::read_observations(&parent.raw_evidence)
            else {
                continue;
            };
            if let Some(observation) = observations.into_iter().find(|item| {
                item.observation_id == hit.observation_id
                    && item.observed_at_ms == hit.observed_at_ms
                    && item.app_name.as_deref() == Some(hit.app_name.as_str())
                    && crate::capture::observed_targets::observation_permitted(item, blocklist)
            }) {
                resolved.push(ResolvedObservation {
                    parent: parent.clone(),
                    observation,
                });
            }
        }
        Ok((resolved, candidates.coverage))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observations_are_indexed_by_original_time_without_copying_target_paths() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("lancedb")).unwrap();
        runtime.block_on(async {
            let index = ObservationIndex::open(dir.path()).await.unwrap();
            let id = "00000000-0000-4000-8000-000000000001";
            let raw = serde_json::json!({"observed_targets":[{"version":1,"observation_id":id,"observed_at_ms":100,"acquisition":"ax_document","app_name":"Preview","target":{"kind":"file_path","value":"/synthetic/paper.pdf","policy_path":"/synthetic/paper.pdf"}}]}).to_string();
            let mut parent = MemoryRecord { id: "before-merge".into(), app_name: "Preview".into(), timestamp: 900, raw_evidence: raw, ..Default::default() };
            index.upsert_parent(&parent).await.unwrap();
            assert_eq!(index.candidates(100, 101, Some("Preview"), 10).await.unwrap().hits[0].parent_id, "before-merge");
            assert!(index.candidates(101, 200, None, 10).await.unwrap().hits.is_empty());
            assert!(index.candidates(100, 101, Some("Chrome"), 10).await.unwrap().hits.is_empty());
            parent.id = "survivor".into();
            parent.timestamp = 2000;
            parent.app_name = "Other survivor app".into();
            index.upsert_parent(&parent).await.unwrap();
            let batch = index.candidates(100, 101, Some("Preview"), 10).await.unwrap();
            assert_eq!(batch.coverage, ObservationCoverage::Incomplete);
            let found = batch.hits;
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].parent_id, "survivor");
            assert_eq!(found[0].observed_at_ms, 100);
            assert!(!format!("{found:?}").contains("paper.pdf"));
            index.remove_parents(&["survivor".into()]).await.unwrap();
            assert!(index.candidates(100, 101, None, 10).await.unwrap().hits.is_empty());
            index.upsert_parent(&parent).await.unwrap();
            index.clear().await.unwrap();
            assert!(index.candidates(100, 101, None, 10).await.unwrap().hits.is_empty());
        });
    }
    #[tokio::test]
    async fn stale_after_commit_request_cannot_restore_deleted_parent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store = tokio::task::spawn_blocking(move || {
            crate::storage::Store::new(&path).map_err(|e| e.to_string())
        })
        .await
        .unwrap()
        .unwrap();
        let raw = serde_json::json!({"observed_targets":[{"version":1,"observation_id":"00000000-0000-4000-8000-000000000001","observed_at_ms":100,"acquisition":"ax_document","app_name":"Preview","target":{"kind":"file_path","value":"/synthetic/paper.pdf","policy_path":"/synthetic/paper.pdf"}}]}).to_string();
        let parent = MemoryRecord {
            id: "parent".into(),
            app_name: "Preview".into(),
            raw_evidence: raw,
            ..Default::default()
        };
        store
            .add_batch_preserving_ids(&[parent.clone()])
            .await
            .unwrap();
        store
            .index_observations_after_commit(&parent)
            .await
            .unwrap();
        assert_eq!(
            store
                .observed_target_candidates(100, 101, None, 10)
                .await
                .unwrap()
                .hits
                .len(),
            1
        );
        assert_eq!(
            store
                .resolve_observed_targets(100, 101, Some("Preview"), 10, &[])
                .await
                .unwrap()
                .0
                .len(),
            1
        );
        assert_eq!(
            store
                .resolve_observed_targets(i64::MIN, i64::MAX, Some("Preview"), 10, &[])
                .await
                .unwrap()
                .0
                .len(),
            1
        );
        assert!(store
            .resolve_observed_targets(101, 102, None, 10, &[])
            .await
            .unwrap()
            .0
            .is_empty());
        assert!(store
            .resolve_observed_targets(100, 101, Some("Chrome"), 10, &[])
            .await
            .unwrap()
            .0
            .is_empty());
        assert!(store
            .resolve_observed_targets(100, 101, None, 10, &["synthetic".into()])
            .await
            .unwrap()
            .0
            .is_empty());
        let mut revised = parent.clone();
        revised.raw_evidence = "{}".into();
        store
            .replace_memory_preserving_chunks(&revised)
            .await
            .unwrap();
        assert!(store
            .resolve_observed_targets(100, 101, None, 10, &[])
            .await
            .unwrap()
            .0
            .is_empty());
        store
            .index_observations_after_commit(&parent)
            .await
            .unwrap();
        assert!(store
            .observed_target_candidates(100, 101, None, 10)
            .await
            .unwrap()
            .hits
            .is_empty());
        store.delete_memory_by_id(&parent.id).await.unwrap();
        store
            .index_observations_after_commit(&parent)
            .await
            .unwrap();
        assert!(store
            .observed_target_candidates(100, 101, None, 10)
            .await
            .unwrap()
            .hits
            .is_empty());
    }
}
