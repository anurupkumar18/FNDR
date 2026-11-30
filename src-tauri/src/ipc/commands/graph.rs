//! Tauri commands for the insight Lance graph (`graph_nodes` / `graph_edges`).

use std::sync::Arc;

use serde::Serialize;
use tauri::State;
use uuid::Uuid;

use crate::graph::community::{attach_louvain_metadata, cluster_0_display_name, louvain_partition};
use crate::graph::graph_store::GraphStore;
use crate::graph::pathfinding::find_path;
use crate::graph::schema::{GraphNode, GraphSubgraph};
use crate::graph::traversal::god_nodes;
use crate::telemetry::runtime_metrics;
use crate::AppState;

#[derive(Debug, Clone, Serialize)]
pub struct GraphPathDto {
    pub nodes: Vec<Uuid>,
    pub avg_confidence: f32,
}

#[tauri::command]
pub async fn get_graph_for_project(
    state: State<'_, Arc<AppState>>,
    project_label: String,
) -> Result<GraphSubgraph, String> {
    let gs = GraphStore::new(state.store.clone());
    let mut sub = gs
        .get_project_subgraph(&project_label)
        .await
        .map_err(|e| e.to_string())?;
    attach_louvain_metadata(&mut sub);
    Ok(sub)
}

#[tauri::command]
pub async fn get_full_graph(state: State<'_, Arc<AppState>>) -> Result<GraphSubgraph, String> {
    let gs = GraphStore::new(state.store.clone());
    let nodes = gs.all_nodes().await.map_err(|e| e.to_string())?;
    let edges = gs.all_edges().await.map_err(|e| e.to_string())?;
    let mut sub = GraphSubgraph {
        nodes,
        edges,
        ..Default::default()
    };
    attach_louvain_metadata(&mut sub);
    Ok(sub)
}

#[tauri::command]
pub async fn get_node_detail(
    state: State<'_, Arc<AppState>>,
    id: Uuid,
) -> Result<Option<GraphNode>, String> {
    let gs = GraphStore::new(state.store.clone());
    let nodes = gs.all_nodes().await.map_err(|e| e.to_string())?;
    Ok(nodes.into_iter().find(|n| n.id == id))
}

#[tauri::command]
pub async fn find_graph_path(
    state: State<'_, Arc<AppState>>,
    from: Uuid,
    to: Uuid,
) -> Result<Option<GraphPathDto>, String> {
    let gs = GraphStore::new(state.store.clone());
    let nodes = gs.all_nodes().await.map_err(|e| e.to_string())?;
    let edges = gs.all_edges().await.map_err(|e| e.to_string())?;
    let sub = GraphSubgraph {
        nodes,
        edges,
        ..Default::default()
    };
    Ok(
        find_path(&sub, from, to).map(|(nodes, avg_confidence)| GraphPathDto {
            nodes,
            avg_confidence,
        }),
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct GodNodesResponse {
    pub nodes: Vec<(Uuid, f32)>,
    pub louvain: std::collections::HashMap<Uuid, usize>,
    pub cluster_0_name: String,
}

#[tauri::command]
pub async fn get_god_nodes(
    state: State<'_, Arc<AppState>>,
    k: usize,
) -> Result<GodNodesResponse, String> {
    let gs = GraphStore::new(state.store.clone());
    let nodes = gs.all_nodes().await.map_err(|e| e.to_string())?;
    let edges = gs.all_edges().await.map_err(|e| e.to_string())?;
    let sub = GraphSubgraph {
        nodes,
        edges,
        ..Default::default()
    };
    let ranked = god_nodes(&sub, k.max(1));
    let part = louvain_partition(&sub);
    let c0 = cluster_0_display_name(&sub, &part);
    Ok(GodNodesResponse {
        nodes: ranked,
        louvain: part,
        cluster_0_name: c0,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphBackfillReport {
    pub scanned: usize,
    pub queued: usize,
    pub low_confidence_queued: usize,
}

async fn commit_graph_updates_internal(
    state: Arc<AppState>,
    bypass_resource_gate: bool,
) -> Result<(), String> {
    if !bypass_resource_gate && !crate::system_resources::allows_graph_idle_commit(state.as_ref()) {
        return Ok(());
    }
    let stamp = state.privacy_policy.snapshot()?;
    let pending: Vec<crate::PendingGraphUpdate> = {
        let mut q = state.pending_graph_updates.lock();
        std::mem::take(&mut *q)
    };
    let low_confidence: Vec<crate::PendingGraphUpdate> = {
        let mut q = state.low_confidence_graph_candidates.lock();
        std::mem::take(&mut *q)
    };
    if pending.is_empty() && low_confidence.is_empty() {
        return Ok(());
    }
    let t0 = std::time::Instant::now();
    let gs = GraphStore::new(state.store.clone());
    let mut merged_nodes = 0usize;
    let mut merged_edges = 0usize;
    let mut conflicts = 0usize;
    let mut low_conf_nodes = 0usize;
    let mut low_conf_edges = 0usize;

    // Nodes are stored without a vector. Nothing searched node vectors (the
    // one reader, `search_graph`, had no caller), and embedding about four
    // nodes per capture took the shared embedder from search (2026-10-13).
    let mut seen = std::collections::HashSet::new();
    for batch in pending.iter().chain(low_confidence.iter()) {
        if !seen.insert(batch.memory_id.clone()) {
            continue;
        }
        let _write = state.store.source_projection_guard().await;
        let Some(current) = crate::context_runtime::current_projection_source(
            &state, &batch.memory_id, &stamp,
        ).await? else {
            continue;
        };
        // Queue payloads are hints only. Recompute from the exact current parent
        // while deletion/replacement is excluded; never replay serialized nodes.
        let normalized = crate::storage::normalize_record_for_index(&current);
        let extracted = crate::capture::entity_extractor::extract(&normalized);
        let is_low_confidence = extracted.overall_confidence < 0.5;
        for n in &extracted.nodes {
            let mut node = n.clone();
            if is_low_confidence {
                low_conf_nodes += 1;
                if let Some(obj) = node.metadata.as_object_mut() {
                    obj.insert("low_confidence".to_string(), serde_json::json!(true));
                } else {
                    node.metadata = serde_json::json!({ "low_confidence": true });
                }
            }
            gs.upsert_node(&node).await.map_err(|e| e.to_string())?;
            merged_nodes += 1;
        }
        for e in &extracted.edges {
            if is_low_confidence {
                low_conf_edges += 1;
            }
            if e.conflict_flag {
                conflicts += 1;
            }
            gs.upsert_edge(e).await.map_err(|e| e.to_string())?;
            merged_edges += 1;
        }
    }
    let stale = {
        // mark_stale also rewrites nodes; serialize its read/modify/write with erasure.
        let _write = state.store.source_projection_guard().await;
        if state.privacy_policy.is_current(&stamp) {
            gs.mark_stale(30).await.map_err(|e| e.to_string())?
        } else {
            0
        }
    };
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    runtime_metrics::record_ms("graph.commit_ms", elapsed_ms);
    tracing::info!(
        target: "fndr::graph_commit",
        merged_nodes,
        merged_edges,
        low_conf_nodes,
        low_conf_edges,
        conflicts,
        stale_marked = stale,
        elapsed_ms,
        "commit_graph_updates completed"
    );
    Ok(())
}

/// Drain queued graph updates when resource gating allows.
pub async fn commit_graph_updates(state: Arc<AppState>) -> Result<(), String> {
    commit_graph_updates_internal(state, false).await
}

/// Immediate graph commit path for post-capture freshness.
pub async fn commit_graph_updates_now(state: Arc<AppState>) -> Result<(), String> {
    commit_graph_updates_internal(state, true).await
}

#[tauri::command]
pub async fn backfill_graph_from_existing_memories(
    state: State<'_, Arc<AppState>>,
    limit: Option<usize>,
) -> Result<GraphBackfillReport, String> {
    let all = state
        .inner()
        .store
        .list_all_memories()
        .await
        .map_err(|e| e.to_string())?;
    let take_n = limit.unwrap_or(2500).max(1);
    let scanned = all.len().min(take_n);
    for record in all.iter().take(take_n) {
        state.inner().enqueue_graph_from_flushed_memory(record);
    }
    let queued = state.inner().pending_graph_updates.lock().len();
    let low_confidence_queued = state.inner().low_confidence_graph_candidates.lock().len();
    commit_graph_updates_internal(state.inner().clone(), true).await?;
    Ok(GraphBackfillReport {
        scanned,
        queued,
        low_confidence_queued,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{MemoryRecord, StateStore, Store};

    #[test]
    fn queued_projection_reloads_sources_and_never_replays_missing_or_private_payloads() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(dir.path()).unwrap());
        let state = Arc::new(AppState::new(dir.path().to_path_buf(), Default::default(),
            store.clone(), Arc::new(StateStore::new(dir.path()).unwrap()),
            crate::graph::GraphStore::new(store.clone()), None));
        rt.block_on(async {
            let record = |id: &str, project: &str| MemoryRecord {
                id: id.into(), app_name: "Editor".into(), project: project.into(),
                clean_text: "Reviewed deployment implementation and release checks".into(),
                snippet: "Deployment checks".into(), ..Default::default()
            };
            let stale = record("current", "STALE_PROJECT");
            let current = record("current", "CurrentProject");
            let deleted = record("deleted", "PRIVATE_DELETED");
            let mut private = record("private", "PRIVATE_BLOCKED");
            private.app_name = "PrivateWorkspace".into();
            store.add_batch_preserving_ids(&[current, deleted.clone(), private.clone()]).await.unwrap();
            for row in [stale, deleted.clone(), private, record("missing", "PRIVATE_MISSING")] {
                state.enqueue_graph_from_flushed_memory(&row);
            }
            store.delete_memory_by_id(&deleted.id).await.unwrap();
            state.config.write().blocklist = vec!["privateworkspace".into()];
            commit_graph_updates_now(state.clone()).await.unwrap();
            let graph = GraphStore::new(store);
            let nodes = graph.all_nodes().await.unwrap();
            assert!(nodes.iter().any(|node| node.label == "CurrentProject"));
            let json = serde_json::to_string(&nodes).unwrap();
            assert!(!json.contains("STALE_PROJECT"));
            assert!(!json.contains("PRIVATE_"));
            assert!(nodes.iter().all(|node| node.source_memory_ids == ["current"]));
        });
    }
}
