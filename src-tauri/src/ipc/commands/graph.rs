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

/// The source writer guard must be held by the caller through publication.
/// Stored labels and edges are candidates only; fields and relations are rebuilt
/// from currently authorized source records before they leave the process.
pub(crate) async fn authorized_graph_admitted(
    state: &Arc<AppState>,
    agent_context: bool,
) -> Result<(GraphSubgraph, bool), String> {
    const NODES: usize = 1500;
    const EDGES: usize = 4500;
    let gs = GraphStore::new(state.store.clone());
    let (stored_nodes, nodes_truncated) =
        gs.bounded_nodes(NODES).await.map_err(|e| e.to_string())?;
    let (stored_edges, edges_truncated) =
        gs.bounded_edges(EDGES).await.map_err(|e| e.to_string())?;
    let mut ids = stored_nodes
        .iter()
        .filter(|n| n.source_memory_ids.len() <= 64)
        .flat_map(|n| n.source_memory_ids.iter().cloned())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    let sources_truncated = ids.len() > 4096;
    ids.truncate(4096);
    let blocklist = state.config.read().blocklist.clone();
    let mut parents = std::collections::HashMap::new();
    for chunk in ids.chunks(64) {
        for (id, record) in state
            .store
            .get_memories_by_ids(chunk)
            .await
            .map_err(|e| e.to_string())?
        {
            let allowed = if agent_context {
                crate::context_runtime::context_memory_is_visible(&record, &blocklist)
            } else {
                crate::context_runtime::retrieve::memory_is_visible(&record, &blocklist)
            };
            if allowed && !crate::memory_review::source::record_has_merged_source(&record) {
                parents.insert(id, record);
            }
        }
    }
    let mut derived_nodes = std::collections::HashMap::new();
    let mut derived_edges = std::collections::HashMap::new();
    for (id, record) in &parents {
        // Generated project/topic/action fields can contain untracked neighbors.
        // Only host capture metadata may establish this read projection.
        let source = crate::storage::MemoryRecord {
            id: record.id.clone(),
            session_id: record.session_id.clone(),
            url: record.url.clone(),
            timestamp: record.timestamp,
            app_name: record.app_name.clone(),
            window_title: record.window_title.clone(),
            // Display weights for host associations, not semantic confidence.
            insight_card_confidence: 1.0,
            confidence_score: 1.0,
            ..Default::default()
        };
        let extracted = crate::capture::entity_extractor::extract(&source);
        let at = chrono::DateTime::from_timestamp_millis(record.timestamp)
            .unwrap_or(chrono::DateTime::<chrono::Utc>::UNIX_EPOCH);
        for mut node in extracted.nodes {
            node.created_at = at;
            node.updated_at = at;
            derived_nodes.entry((id.clone(), node.id)).or_insert(node);
        }
        for mut edge in extracted.edges {
            edge.created_at = at;
            derived_edges
                .entry((edge.source_id, edge.target_id, edge.edge_type))
                .or_insert(edge);
        }
    }
    // Generated relationships and unindexed history are not certified by this view.
    let mut incomplete = true;
    incomplete |= nodes_truncated || edges_truncated || sources_truncated;
    let mut nodes = Vec::new();
    for stored in stored_nodes {
        if stored.source_memory_ids.is_empty()
            || stored.source_memory_ids.len() > 64
            || !stored
                .source_memory_ids
                .iter()
                .all(|id| parents.contains_key(id))
        {
            incomplete = true;
            continue;
        }
        let current = stored
            .source_memory_ids
            .iter()
            .find_map(|id| derived_nodes.get(&(id.clone(), stored.id)));
        match current {
            Some(node) if node.node_type == stored.node_type => nodes.push(node.clone()),
            _ => incomplete = true,
        }
    }
    let node_ids = nodes
        .iter()
        .map(|node| node.id)
        .collect::<std::collections::HashSet<_>>();
    let mut edges = Vec::new();
    for stored in stored_edges {
        if !node_ids.contains(&stored.source_id) || !node_ids.contains(&stored.target_id) {
            incomplete = true;
            continue;
        }
        if let Some(edge) =
            derived_edges.get(&(stored.source_id, stored.target_id, stored.edge_type))
        {
            let mut edge = edge.clone();
            edge.id = stored.id;
            edges.push(edge);
        } else {
            incomplete = true;
        }
    }
    Ok((
        GraphSubgraph {
            nodes,
            edges,
            ..Default::default()
        },
        incomplete,
    ))
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphRead<T> {
    pub value: T,
    pub policy_stamp: crate::privacy::policy::PolicyStamp,
    pub coverage: &'static str,
}

async fn read_graph<T>(
    state: &Arc<AppState>,
    project: impl FnOnce(GraphSubgraph) -> T,
) -> Result<GraphRead<T>, String> {
    let stamp = state.privacy_policy.snapshot()?;
    let _source = state.store.source_projection_guard().await;
    let (graph, incomplete) = authorized_graph_admitted(state, false).await?;
    let value = project(graph);
    state
        .privacy_policy
        .publish_if_current(&stamp, || GraphRead {
            value,
            policy_stamp: stamp.clone(),
            coverage: if incomplete { "incomplete" } else { "complete" },
        })
}

#[tauri::command]
pub async fn get_graph_for_project(
    state: State<'_, Arc<AppState>>,
    project_label: String,
) -> Result<GraphRead<GraphSubgraph>, String> {
    read_graph(state.inner(), move |graph| {
        let seeds = graph
            .nodes
            .iter()
            .filter(|node| {
                node.node_type == crate::graph::schema::GraphNodeType::Project
                    && node.label.eq_ignore_ascii_case(&project_label)
            })
            .map(|node| node.id)
            .collect::<Vec<_>>();
        let mut ids = std::collections::HashSet::new();
        for seed in seeds {
            ids.extend(
                crate::graph::traversal::bfs_neighborhood(&graph, seed, 3)
                    .nodes
                    .into_iter()
                    .map(|n| n.id),
            );
        }
        let mut sub = GraphSubgraph {
            nodes: graph
                .nodes
                .into_iter()
                .filter(|n| ids.contains(&n.id))
                .collect(),
            edges: graph
                .edges
                .into_iter()
                .filter(|e| ids.contains(&e.source_id) && ids.contains(&e.target_id))
                .collect(),
            ..Default::default()
        };
        attach_louvain_metadata(&mut sub);
        sub
    })
    .await
}

#[tauri::command]
pub async fn get_full_graph(
    state: State<'_, Arc<AppState>>,
) -> Result<GraphRead<GraphSubgraph>, String> {
    read_graph(state.inner(), |mut graph| {
        attach_louvain_metadata(&mut graph);
        graph
    })
    .await
}

#[tauri::command]
pub async fn get_node_detail(
    state: State<'_, Arc<AppState>>,
    id: Uuid,
) -> Result<GraphRead<Option<GraphNode>>, String> {
    read_graph(state.inner(), move |graph| {
        graph.nodes.into_iter().find(|n| n.id == id)
    })
    .await
}

#[tauri::command]
pub async fn find_graph_path(
    state: State<'_, Arc<AppState>>,
    from: Uuid,
    to: Uuid,
) -> Result<GraphRead<Option<GraphPathDto>>, String> {
    read_graph(state.inner(), move |graph| {
        find_path(&graph, from, to).map(|(nodes, avg_confidence)| GraphPathDto {
            nodes,
            avg_confidence,
        })
    })
    .await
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
) -> Result<GraphRead<GodNodesResponse>, String> {
    read_graph(state.inner(), move |graph| {
        let ranked = god_nodes(&graph, k.clamp(1, 1500));
        let part = louvain_partition(&graph);
        let c0 = cluster_0_display_name(&graph, &part);
        GodNodesResponse {
            nodes: ranked,
            louvain: part,
            cluster_0_name: c0,
        }
    })
    .await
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
        let Some(current) =
            crate::context_runtime::current_projection_source(&state, &batch.memory_id, &stamp)
                .await?
        else {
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
        let state = Arc::new(AppState::new(
            dir.path().to_path_buf(),
            Default::default(),
            store.clone(),
            Arc::new(StateStore::new(dir.path()).unwrap()),
            crate::graph::GraphStore::new(store.clone()),
            None,
        ));
        rt.block_on(async {
            let record = |id: &str, project: &str| MemoryRecord {
                id: id.into(),
                app_name: "Editor".into(),
                project: project.into(),
                clean_text: "Reviewed deployment implementation and release checks".into(),
                snippet: "Deployment checks".into(),
                ..Default::default()
            };
            let stale = record("current", "STALE_PROJECT");
            let current = record("current", "CurrentProject");
            let deleted = record("deleted", "PRIVATE_DELETED");
            let mut private = record("private", "PRIVATE_BLOCKED");
            private.app_name = "PrivateWorkspace".into();
            store
                .add_batch_preserving_ids(&[current, deleted.clone(), private.clone()])
                .await
                .unwrap();
            for row in [
                stale,
                deleted.clone(),
                private,
                record("missing", "PRIVATE_MISSING"),
            ] {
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
            assert!(nodes
                .iter()
                .all(|node| node.source_memory_ids == ["current"]));
        });
    }
    #[test]
    fn read_graph_rebuilds_only_current_native_associations() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(dir.path()).unwrap());
        let state = Arc::new(AppState::new(
            dir.path().to_path_buf(),
            Default::default(),
            store.clone(),
            Arc::new(StateStore::new(dir.path()).unwrap()),
            crate::graph::GraphStore::new(store.clone()),
            None,
        ));
        rt.block_on(async {
            let make = |id: &str, app: &str, project: &str, url: Option<&str>| MemoryRecord {
                id: id.into(),
                app_name: app.into(),
                window_title: "Visible document".into(),
                clean_text: "Reviewed synthetic deployment history and release checks.".into(),
                session_id: format!("session-{id}"),
                project: project.into(),
                url: url.map(str::to_string),
                insight_card_confidence: 1.0,
                confidence_score: 1.0,
                ..Default::default()
            };
            let private = make(
                "private",
                "PrivateWorkspace",
                "ProjectX",
                Some("https://example.test/path"),
            );
            let project = make("public-project", "Editor", "ProjectX", None);
            let url = make(
                "public-url",
                "Editor",
                "",
                Some("https://example.test/path"),
            );
            let mut merged = make(
                "merged",
                "Editor",
                "",
                Some("https://example.test/private-history"),
            );
            merged.consolidated_from = vec!["old-private".into()];
            store
                .add_batch_preserving_ids(&[
                    private.clone(),
                    project.clone(),
                    url.clone(),
                    merged.clone(),
                ])
                .await
                .unwrap();
            let gs = GraphStore::new(store.clone());
            for row in [&private, &project, &url, &merged] {
                let extraction = crate::capture::entity_extractor::extract(row);
                for node in extraction.nodes {
                    gs.upsert_node(&node).await.unwrap();
                }
                for edge in extraction.edges {
                    gs.upsert_edge(&edge).await.unwrap();
                }
            }
            state.config.write().blocklist = vec!["privateworkspace".into()];
            let result = read_graph(&state, |graph| graph).await.unwrap();
            assert_eq!(result.coverage, "incomplete");
            assert!(result.value.nodes.iter().any(|node| node.node_type
                == crate::graph::schema::GraphNodeType::Memory
                && node.source_memory_ids == ["public-url"]));
            assert!(result
                .value
                .nodes
                .iter()
                .any(|node| node.label.contains("example.test/path")));
            assert!(result
                .value
                .edges
                .iter()
                .any(|edge| edge.edge_type == crate::graph::schema::GraphEdgeType::MentionedIn));
            assert!(!result
                .value
                .nodes
                .iter()
                .any(|node| node.label == "ProjectX"));
            assert!(!result
                .value
                .edges
                .iter()
                .any(|edge| edge.edge_type == crate::graph::schema::GraphEdgeType::AppliesTo));
            let payload = serde_json::to_string(&result).unwrap();
            assert!(!payload.contains("private"));
            assert!(!payload.contains("merged"));
            state
                .is_incognito
                .store(true, std::sync::atomic::Ordering::SeqCst);
            state
                .is_paused
                .store(true, std::sync::atomic::Ordering::SeqCst);
            assert!(read_graph(&state, |graph| graph)
                .await
                .unwrap()
                .value
                .nodes
                .iter()
                .any(|node| node.source_memory_ids == ["public-url"]));
            store.delete_memory_by_id("public-url").await.unwrap();
            let after = read_graph(&state, |graph| graph).await.unwrap();
            assert!(after
                .value
                .nodes
                .iter()
                .all(|node| !node.source_memory_ids.iter().any(|id| id == "public-url")));
        });
    }
}
