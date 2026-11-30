//! Memory quality, debug inspector, rebuild, retrieval eval.

use super::common::truncate_chars;
use crate::context_runtime;
use crate::context_runtime::retrieve::memory_is_visible;
use crate::memory_embedding_document::compose_memory_embedding_document;
use crate::memory_quality::{
    classify_storage_outcome, is_low_evidence_visual_fallback_record,
    quality_gate_reason as shared_quality_gate_reason,
};
use crate::search::QueryContext;
use crate::storage::{MemoryRecord, SearchResult};
use crate::AppState;
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use tauri::State;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryScoreBreakdown {
    pub specificity: f32,
    pub intent: f32,
    pub entity: f32,
    pub usefulness: f32,
    pub evidence: f32,
    pub ocr_noise: f32,
    pub graph_readiness: f32,
    pub retrieval_value: f32,
    /// Top-k span concentration on clean_text — higher means a few dense spans
    /// carry the document's signal.
    #[serde(default)]
    pub salience_concentration: f32,
    /// Non-empty topic that meaningfully overlaps memory_context / entities.
    #[serde(default)]
    pub topic_clarity: f32,
    /// Composite of OCR noise + (1 − salience_concentration). Higher means
    /// the record is harder to retrieve usefully.
    #[serde(default)]
    pub pollution_ratio: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryGraphSnapshot {
    pub nodes: Vec<serde_json::Value>,
    pub edges: Vec<serde_json::Value>,
    pub weak_evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryDebugInspector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_stamp: Option<crate::privacy::policy::PolicyStamp>,
    pub memory_id: String,
    pub memory_context: String,
    pub project: String,
    pub topic: String,
    pub workflow: String,
    pub activity_type: String,
    pub user_intent: String,
    pub entities: Vec<String>,
    pub actions: Vec<String>,
    pub quality_scores: MemoryScoreBreakdown,
    pub grounding_confidence: f32,
    pub extraction_issues: Vec<String>,
    pub ocr_quality_stats: OcrQualityStats,
    pub embedding_diagnostics: EmbeddingDiagnostics,
    pub embedding_text: String,
    pub search_aliases: Vec<String>,
    pub raw_ocr_evidence: serde_json::Value,
    /// Import / vision pipeline fields from `raw_evidence` JSON when present.
    #[serde(default)]
    pub visual_semantics: serde_json::Value,
    pub graph: MemoryGraphSnapshot,
    pub storage_outcome: String,
    pub quality_gate_reason: String,
    #[serde(default)]
    pub review_backlog: MemoryReviewBacklogCounts,
    pub query_match_reasons: Vec<String>,
    pub related_knowledge_pages: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryReviewBacklogCounts {
    pub pending: usize,
    pub pending_visual_semantics: usize,
    pub review_failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OcrQualityStats {
    pub total_lines: usize,
    pub kept_lines: usize,
    pub low_conf_lines: usize,
    pub dropped_noise_lines: usize,
    pub dropped_low_signal_lines: usize,
    pub avg_line_score: f32,
    pub ocr_confidence: f32,
    pub ocr_blocks: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EmbeddingDiagnostics {
    pub structured_prefix_ratio: f32,
    pub evidence_tail_chars: usize,
    pub dominated_by_raw_ocr: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryQualityFlag {
    pub memory_id: String,
    pub summary: String,
    pub app_name: String,
    pub timestamp: i64,
    pub storage_outcome: String,
    pub issues: Vec<String>,
    pub scores: MemoryScoreBreakdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemoryValidationReport {
    pub generated_at: i64,
    pub lookback_minutes: u32,
    pub total_memories: usize,
    pub flagged_memories: Vec<MemoryQualityFlag>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RebuildMemoryPreview {
    pub memory_id: String,
    pub before_memory_context: String,
    pub after_memory_context: String,
    pub before_embedding_text: String,
    pub after_embedding_text: String,
    pub before_aliases: Vec<String>,
    pub after_aliases: Vec<String>,
    pub before_storage_outcome: String,
    pub after_storage_outcome: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RebuildMemoryContextReport {
    pub dry_run: bool,
    pub start: i64,
    pub end: i64,
    pub scanned: usize,
    pub changed: usize,
    pub previews: Vec<RebuildMemoryPreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RetrievalEvalCase {
    pub category: String,
    pub query: String,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RetrievalEvalRow {
    pub category: String,
    pub query: String,
    pub top_1_relevant: bool,
    pub top_5_relevant: bool,
    pub matched_by_semantic: bool,
    pub matched_by_prefix: bool,
    pub matched_by_fuzzy: bool,
    pub matched_by_ngram: bool,
    pub matched_by_graph: bool,
    pub matched_by_alias: bool,
    pub query_expansion_terms: Vec<String>,
    pub bad_match_reason: Option<String>,
    pub top_memory_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RetrievalEvalReport {
    pub generated_at: i64,
    pub total_queries: usize,
    pub top1_hits: usize,
    pub top5_hits: usize,
    pub rows: Vec<RetrievalEvalRow>,
}
fn normalize_debug_text(value: &str) -> String {
    value
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch.is_ascii_whitespace() {
                ch
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn dedupe_trimmed_strings(values: impl IntoIterator<Item = String>, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = normalize_debug_text(trimmed);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(trimmed.to_string());
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn raw_evidence_json(raw_evidence: &str) -> Option<Value> {
    let trimmed = raw_evidence.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(trimmed).ok()
}

fn inspector_evidence_json(raw: &str) -> Option<Value> {
    let mut value = raw_evidence_json(raw)?;
    value.as_object_mut()?.remove("review_history");
    Some(value)
}

fn derive_grounding_confidence(memory: &MemoryRecord, evidence: Option<&Value>) -> f32 {
    evidence
        .and_then(|value| {
            value
                .get("extraction_grounding_confidence")
                .and_then(Value::as_f64)
                .map(|value| value as f32)
        })
        .unwrap_or(memory.extraction_confidence.clamp(0.0, 1.0))
        .clamp(0.0, 1.0)
}

fn derive_extraction_issues(evidence: Option<&Value>) -> Vec<String> {
    evidence
        .and_then(|value| value.get("extraction_issues"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToString::to_string)
                .take(24)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn derive_ocr_quality_stats(memory: &MemoryRecord, evidence: Option<&Value>) -> OcrQualityStats {
    let quality = evidence
        .and_then(|value| value.get("ocr_quality"))
        .cloned()
        .unwrap_or(Value::Null);
    OcrQualityStats {
        total_lines: quality
            .get("total_lines")
            .and_then(Value::as_u64)
            .unwrap_or(memory.ocr_block_count as u64) as usize,
        kept_lines: quality
            .get("kept_lines")
            .and_then(Value::as_u64)
            .unwrap_or(memory.ocr_block_count as u64) as usize,
        low_conf_lines: quality
            .get("low_conf_lines")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        dropped_noise_lines: quality
            .get("dropped_noise_lines")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        dropped_low_signal_lines: quality
            .get("dropped_low_signal_lines")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        avg_line_score: quality
            .get("avg_line_score")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32,
        ocr_confidence: memory.ocr_confidence,
        ocr_blocks: memory.ocr_block_count,
    }
}

fn derive_embedding_diagnostics(memory: &MemoryRecord) -> EmbeddingDiagnostics {
    let embedding_norm = normalize_debug_text(&memory.embedding_text);
    let clean_norm = normalize_debug_text(&memory.clean_text);
    let evidence_index = embedding_norm
        .find("evidence ")
        .unwrap_or(embedding_norm.len());
    let prefix = &embedding_norm[..evidence_index];
    let structured_markers = [
        "intent", "project", "topic", "workflow", "context", "entities", "files",
    ];
    let marker_hits = structured_markers
        .iter()
        .filter(|marker| prefix.contains(*marker))
        .count();
    let structured_prefix_ratio =
        (marker_hits as f32 / structured_markers.len() as f32).clamp(0.0, 1.0);
    let clean_prefix = clean_norm.chars().take(42).collect::<String>();
    let dominated = embedding_norm.len() > 60
        && !clean_prefix.is_empty()
        && embedding_norm.starts_with(&clean_prefix);
    EmbeddingDiagnostics {
        structured_prefix_ratio,
        evidence_tail_chars: embedding_norm
            .split("evidence:")
            .nth(1)
            .map(str::trim)
            .map(str::len)
            .unwrap_or(0),
        dominated_by_raw_ocr: dominated,
    }
}

fn is_vague_memory_context(value: &str) -> bool {
    let normalized = normalize_debug_text(value);
    if normalized.split_whitespace().count() < 10 {
        return true;
    }
    let vague_markers = [
        "user engaged with",
        "low confidence",
        "ui elements",
        "window and saw",
        "general browsing",
        "some activity",
    ];
    vague_markers
        .iter()
        .any(|marker| normalized.contains(marker))
}

fn regenerate_search_aliases_basic(record: &MemoryRecord) -> Vec<String> {
    // Delegate to the store-side noun-phrase generator so capture and rebuild
    // paths produce identical alias sets. Falls back to a small heuristic seed
    // when the structured fields are empty (legacy rows).
    let aliases = crate::storage::generate_search_aliases_public(record);
    if !aliases.is_empty() {
        return aliases;
    }
    dedupe_trimmed_strings(
        vec![
            record.app_name.clone(),
            record.window_title.clone(),
            record.memory_context.clone(),
        ],
        24,
    )
}

fn derive_rebuild_memory_context(
    _previous: Option<&MemoryRecord>,
    current: &MemoryRecord,
    _next: Option<&MemoryRecord>,
    source: &crate::memory_review::source::SourceInput,
) -> String {
    if !current.memory_context.trim().is_empty()
        && !is_vague_memory_context(&current.memory_context)
    {
        return current.memory_context.trim().to_string();
    }
    // Session adjacency and old generated tags do not authorize copying another
    // source or promoting inferred intent into a fact. Retain this source only.
    let text = source.text.trim();
    if text.chars().count() <= 900 {
        return text.to_string();
    }
    let prefix: String = text.chars().take(900).collect();
    prefix
        .rfind('\n')
        .map(|end| prefix[..end].trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| current.memory_context.clone())
}

pub(crate) fn classify_storage_outcome_with_config(
    record: &MemoryRecord,
    config: &crate::config::MemoryQualityConfig,
) -> String {
    classify_storage_outcome(record, config)
}

fn memory_quality_scores(memory: &MemoryRecord) -> MemoryScoreBreakdown {
    MemoryScoreBreakdown {
        specificity: memory.specificity_score,
        intent: memory.intent_score,
        entity: memory.entity_score,
        usefulness: memory.agent_usefulness_score,
        evidence: memory.evidence_confidence,
        ocr_noise: memory.ocr_noise_score,
        graph_readiness: memory.graph_readiness_score,
        retrieval_value: memory.retrieval_value_score,
        salience_concentration: crate::storage::salience_concentration_score(memory),
        topic_clarity: crate::storage::topic_clarity_score(memory),
        pollution_ratio: crate::storage::pollution_ratio_score(memory),
    }
}

fn build_query_match_reasons(memory: &MemoryRecord, query: &str) -> Vec<String> {
    let normalized_query = normalize_debug_text(query);
    if normalized_query.is_empty() {
        return Vec::new();
    }
    let context = normalize_debug_text(&format!(
        "{} {} {} {} {}",
        memory.memory_context,
        memory.display_summary,
        memory.clean_text,
        memory.search_aliases.join(" "),
        memory.project
    ));
    let mut reasons = Vec::new();
    if context.contains(&normalized_query) {
        reasons.push("exact_query_phrase".to_string());
    }
    let query_tokens = normalized_query
        .split_whitespace()
        .filter(|token| token.len() > 1)
        .collect::<Vec<_>>();
    let mut matched_tokens = 0usize;
    for token in &query_tokens {
        if context.contains(token) {
            matched_tokens += 1;
        }
    }
    if !query_tokens.is_empty() && matched_tokens > 0 {
        reasons.push(format!(
            "token_overlap:{}/{}",
            matched_tokens,
            query_tokens.len()
        ));
    }
    if memory
        .search_aliases
        .iter()
        .any(|alias| normalize_debug_text(alias).contains(&normalized_query))
    {
        reasons.push("matched_alias".to_string());
    }
    if let Some(url) = memory.url.as_deref() {
        if normalize_debug_text(url).contains(&normalized_query) {
            reasons.push("matched_url".to_string());
        }
    }
    reasons
}

// Legacy graph rows without typed memory provenance cannot establish that their
// generated labels are safe to show. Keep them stored, but omit them here.
fn graph_backing_ids(node_id: Option<&str>, metadata: &Value) -> Option<Vec<String>> {
    let mut ids = context_runtime::graph_memory_references(metadata)?;
    if let Some(id) = node_id.and_then(|id| id.strip_prefix("memory:")) {
        if id.is_empty() {
            return None;
        }
        ids.push(id.to_string());
    }
    ids.sort();
    ids.dedup();
    Some(ids)
}

async fn visible_backing_ids(
    state: &AppState,
    mut ids: Vec<String>,
    blocklist: &[String],
) -> Result<HashSet<String>, String> {
    ids.sort();
    ids.dedup();
    let rows = state
        .store
        .get_memories_by_ids(&ids)
        .await
        .map_err(|e| e.to_string())?;
    let mut visible = HashSet::new();
    let mut alias_lookups = 0;
    for id in ids {
        if let Some(record) = rows.get(&id) {
            if memory_is_visible(record, blocklist) {
                visible.insert(id);
            }
        } else if alias_lookups < 64 {
            alias_lookups += 1;
            // Retain old citations only when the canonical survivor is visible.
            // Stale references beyond the lookup budget remain excluded.
            if let Some(record) = state
                .store
                .get_memory_by_id(&id)
                .await
                .map_err(|e| e.to_string())?
            {
                if memory_is_visible(&record, blocklist) {
                    visible.insert(id);
                }
            }
        }
    }
    Ok(visible)
}

async fn build_memory_graph_snapshot(
    state: &AppState,
    memory: &MemoryRecord,
    blocklist: &[String],
) -> Result<MemoryGraphSnapshot, String> {
    let nodes = state
        .store
        .get_all_nodes()
        .await
        .map_err(|e| e.to_string())?;
    let edges = state
        .store
        .get_all_edges()
        .await
        .map_err(|e| e.to_string())?;
    let memory_node_id = format!("memory:{}", memory.id);
    let candidates = nodes
        .iter()
        .filter(|node| {
            node.id == memory_node_id
                || memory.graph_node_ids.iter().any(|id| id == &node.id)
                || node.metadata.get("memory_id").and_then(Value::as_str)
                    == Some(memory.id.as_str())
        })
        .filter_map(|node| {
            let ids = graph_backing_ids(Some(&node.id), &node.metadata)?;
            (!ids.is_empty()).then_some((node, ids))
        })
        .collect::<Vec<_>>();
    let edge_candidates = edges
        .iter()
        .filter(|edge| {
            edge.source == memory_node_id
                || edge.target == memory_node_id
                || memory.graph_edge_ids.iter().any(|id| id == &edge.id)
        })
        .filter_map(|edge| graph_backing_ids(None, &edge.metadata).map(|ids| (edge, ids)))
        .collect::<Vec<_>>();
    let backing_ids = candidates
        .iter()
        .flat_map(|(_, ids)| ids.iter().cloned())
        .chain(
            edge_candidates
                .iter()
                .flat_map(|(_, ids)| ids.iter().cloned()),
        )
        .collect();
    let visible = visible_backing_ids(state, backing_ids, blocklist).await?;
    let safe_nodes = candidates
        .into_iter()
        .filter(|(_, ids)| ids.iter().all(|id| visible.contains(id)))
        .map(|(node, _)| node)
        .collect::<Vec<_>>();
    let safe_node_ids: HashSet<&str> = safe_nodes.iter().map(|node| node.id.as_str()).collect();
    let selected_nodes = safe_nodes.iter().map(|node| serde_json::json!({
        "id":node.id, "type":format!("{:?}", node.node_type), "label":node.label, "created_at":node.created_at
    })).collect();
    let selected_edges: Vec<Value> = edge_candidates
        .into_iter()
        .filter(|(edge, ids)| {
            safe_node_ids.contains(edge.source.as_str())
                && safe_node_ids.contains(edge.target.as_str())
                && ids.iter().all(|id| visible.contains(id))
        })
        .map(|(edge, _)| {
            serde_json::json!({
                "id":edge.id, "type":format!("{:?}", edge.edge_type), "source":edge.source,
                "target":edge.target, "timestamp":edge.timestamp, "metadata":edge.metadata
            })
        })
        .collect();
    let weak_evidence = selected_edges
        .iter()
        .filter_map(|edge| {
            let target = edge.get("target").and_then(serde_json::Value::as_str)?;
            let target_lower = target.to_ascii_lowercase();
            if target_lower.ends_with(":ui")
                || target_lower.ends_with(":chrome")
                || target_lower.ends_with(":window")
            {
                Some(format!("generic_target:{target}"))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();

    Ok(MemoryGraphSnapshot {
        nodes: selected_nodes,
        edges: selected_edges,
        weak_evidence,
    })
}

#[tauri::command]
pub async fn get_memory_debug_inspector(
    state: State<'_, Arc<AppState>>,
    memory_id: String,
    query: Option<String>,
) -> Result<MemoryDebugInspector, String> {
    memory_debug_inspector_stamped(state.inner().as_ref(), &memory_id, query.as_deref()).await
}

async fn memory_debug_inspector_stamped(
    state: &AppState,
    memory_id: &str,
    query: Option<&str>,
) -> Result<MemoryDebugInspector, String> {
    let stamp = state.privacy_policy.snapshot()?;
    let mut inspector = memory_debug_inspector(state, memory_id, query).await?;
    let record = state
        .store
        .get_memory_by_id(memory_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Memory is no longer available.".to_string())?;
    let blocklist = state.config.read().blocklist.clone();
    if record.id != memory_id
        || !memory_is_visible(&record, &blocklist)
        || crate::memory_review::source::record_has_merged_source(&record)
    {
        return Err("Memory is no longer available.".into());
    }
    inspector.policy_stamp = Some(stamp.clone());
    state
        .privacy_policy
        .publish_if_current(&stamp, || inspector)
}

async fn memory_debug_inspector(
    state: &AppState,
    memory_id: &str,
    query: Option<&str>,
) -> Result<MemoryDebugInspector, String> {
    let memory = state
        .store
        .get_memory_by_id(memory_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Memory not found: {memory_id}"))?;
    let blocklist = state.config.read().blocklist.clone();
    if memory.id != memory_id
        || !memory_is_visible(&memory, &blocklist)
        || crate::memory_review::source::record_has_merged_source(&memory)
    {
        return Err(format!("Memory not found: {memory_id}"));
    }
    let graph = build_memory_graph_snapshot(state, &memory, &blocklist).await?;

    let actions = dedupe_trimmed_strings(
        memory
            .action_items
            .iter()
            .map(|item| item.text.clone())
            .chain(memory.decisions.iter().cloned())
            .chain(memory.errors.iter().cloned())
            .chain(memory.todos.iter().cloned())
            .chain(memory.blockers.iter().cloned())
            .chain(memory.results.iter().cloned())
            .chain(memory.next_steps.iter().cloned())
            .collect::<Vec<_>>(),
        16,
    );

    let entities = dedupe_trimmed_strings(
        memory
            .extracted_entities_structured
            .iter()
            .map(|item| item.text.clone())
            .chain(memory.entities.iter().cloned())
            .chain(memory.files_touched.iter().cloned())
            .collect::<Vec<_>>(),
        20,
    );
    let pages = state
        .store
        .list_knowledge_pages(80, None, None)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|page| page.supporting_memory_ids.iter().any(|id| id == &memory.id))
        .collect::<Vec<_>>();
    let visible = visible_backing_ids(
        state,
        pages
            .iter()
            .flat_map(|page| page.supporting_memory_ids.iter().cloned())
            .collect(),
        &blocklist,
    )
    .await?;
    let related_knowledge_pages = pages
        .into_iter()
        .filter(|page| {
            page.supporting_memory_ids
                .iter()
                .all(|id| visible.contains(id))
        })
        .take(12)
        .map(|page| {
            serde_json::json!({
                "page_id":page.page_id, "page_type":page.page_type, "title":page.title,
                "stability":page.stability, "confidence_score":page.confidence_score
            })
        })
        .collect();
    let evidence = inspector_evidence_json(&memory.raw_evidence);
    let inspector_raw = evidence.as_ref().map(Value::to_string).unwrap_or_default();
    let visual_semantics = evidence.clone().unwrap_or_else(|| serde_json::json!({}));
    let grounding_confidence = derive_grounding_confidence(&memory, evidence.as_ref());
    let extraction_issues = derive_extraction_issues(evidence.as_ref());
    let ocr_quality_stats = derive_ocr_quality_stats(&memory, evidence.as_ref());
    let embedding_diagnostics = derive_embedding_diagnostics(&memory);
    let mut inspected_storage_outcome = memory.storage_outcome.clone();
    let mut inspected_quality_gate_reason = memory.quality_gate_reason.clone();
    if is_low_evidence_visual_fallback_record(&memory)
        && matches!(
            inspected_storage_outcome.as_str(),
            "" | "primary_memory_card" | "enriched_memory_card"
        )
    {
        inspected_storage_outcome = "low_quality_evidence".to_string();
        inspected_quality_gate_reason = shared_quality_gate_reason(&memory);
    }
    let backlog_records = state
        .store
        .list_all_memories()
        .await
        .map_err(|e| e.to_string())?;
    let mut review_backlog = MemoryReviewBacklogCounts::default();
    for record in backlog_records
        .iter()
        .filter(|record| memory_is_visible(record, &blocklist))
    {
        match record.enrichment_status.as_str() {
            "pending" => review_backlog.pending += 1,
            "pending_visual_semantics" => review_backlog.pending_visual_semantics += 1,
            "review_failed" => review_backlog.review_failed += 1,
            _ => {}
        }
    }

    Ok(MemoryDebugInspector {
        policy_stamp: None,
        memory_id: memory.id.clone(),
        memory_context: memory.memory_context.clone(),
        project: memory.project.clone(),
        topic: memory.topic.clone(),
        workflow: memory.workflow.clone(),
        activity_type: memory.activity_type.clone(),
        user_intent: memory.user_intent.clone(),
        entities,
        actions,
        quality_scores: memory_quality_scores(&memory),
        grounding_confidence,
        extraction_issues,
        ocr_quality_stats,
        embedding_diagnostics,
        embedding_text: memory.embedding_text.clone(),
        search_aliases: memory.search_aliases.clone(),
        raw_ocr_evidence: serde_json::json!({
            "text": truncate_chars(&memory.text, 1800),
            "clean_text": truncate_chars(&memory.clean_text, 1800),
            "internal_context": truncate_chars(&memory.internal_context, 1400),
            "raw_evidence": truncate_chars(&inspector_raw, 2200),
            "parsed_raw_evidence": evidence,
        }),
        visual_semantics,
        graph,
        storage_outcome: inspected_storage_outcome,
        quality_gate_reason: inspected_quality_gate_reason,
        review_backlog,
        query_match_reasons: query
            .map(|q| build_query_match_reasons(&memory, q))
            .unwrap_or_default(),
        related_knowledge_pages,
    })
}

#[tauri::command]
pub async fn evaluate_recent_memory_quality(
    state: State<'_, Arc<AppState>>,
    lookback_minutes: Option<u32>,
    limit: Option<usize>,
) -> Result<MemoryValidationReport, String> {
    let stamp = state.privacy_policy.snapshot()?;
    let lookback = lookback_minutes.unwrap_or(180).clamp(5, 72 * 60);
    let cap = limit.unwrap_or(180).clamp(10, 1_500);
    let now = chrono::Utc::now().timestamp_millis();
    let start = now - chrono::Duration::minutes(lookback as i64).num_milliseconds();
    let rows = state
        .inner()
        .store
        .get_search_results_in_range(start, now)
        .await
        .map_err(|e| e.to_string())?;
    let mut scanned_total = 0usize;
    let memory_quality_cfg = state.inner().config.read().memory_quality.clone();

    let mut flagged = Vec::new();
    for row in rows.into_iter().rev().take(cap) {
        let Some(memory) = state
            .inner()
            .store
            .get_memory_by_id(&row.id)
            .await
            .map_err(|e| e.to_string())?
        else {
            continue;
        };

        let blocklist = state.inner().config.read().blocklist.clone();
        if !memory_is_visible(&memory, &blocklist) {
            continue;
        }
        scanned_total += 1;
        let graph =
            build_memory_graph_snapshot(state.inner().as_ref(), &memory, &blocklist).await?;
        let mut issues = Vec::new();
        if is_vague_memory_context(&memory.memory_context) {
            issues.push("vague_memory_context".to_string());
        }
        if memory.user_intent.trim().is_empty() {
            issues.push("missing_intent".to_string());
        }
        if memory.project.trim().is_empty()
            && (memory.topic.trim().is_empty() || memory.topic == "unknown")
        {
            issues.push("missing_project_or_topic".to_string());
        }
        if memory.entities.is_empty() && memory.files_touched.is_empty() {
            issues.push("missing_entities".to_string());
        }
        if memory.agent_usefulness_score < 0.60 {
            issues.push("low_agent_usefulness".to_string());
        }
        if memory.ocr_noise_score > 0.50 {
            issues.push("high_ocr_noise".to_string());
        }
        if memory.storage_outcome == "primary_memory_card"
            && classify_storage_outcome_with_config(&memory, &memory_quality_cfg)
                != "primary_memory_card"
        {
            issues.push("primary_should_be_low_quality_evidence".to_string());
        }
        if !graph.weak_evidence.is_empty() {
            issues.push("graph_events_with_weak_evidence".to_string());
        }
        let embedding_norm = normalize_debug_text(&memory.embedding_text);
        let clean_norm = normalize_debug_text(&memory.clean_text);
        let clean_prefix = clean_norm.chars().take(42).collect::<String>();
        if embedding_norm.len() > 60
            && !clean_prefix.is_empty()
            && embedding_norm.starts_with(&clean_prefix)
        {
            issues.push("embedding_text_dominated_by_raw_ocr".to_string());
        }
        if issues.is_empty() {
            continue;
        }
        flagged.push(MemoryQualityFlag {
            memory_id: memory.id.clone(),
            summary: if !memory.memory_context.trim().is_empty() {
                truncate_chars(&memory.memory_context, 180)
            } else {
                truncate_chars(&memory.display_summary, 180)
            },
            app_name: memory.app_name.clone(),
            timestamp: memory.timestamp,
            storage_outcome: memory.storage_outcome.clone(),
            issues,
            scores: memory_quality_scores(&memory),
        });
    }

    let report = MemoryValidationReport {
        generated_at: now,
        lookback_minutes: lookback,
        total_memories: scanned_total,
        flagged_memories: flagged,
    };
    state.privacy_policy.publish_if_current(&stamp, || report)
}

fn repair_allowed(
    state: &AppState,
    record: &MemoryRecord,
    stamp: &crate::privacy::policy::PolicyStamp,
) -> bool {
    !state.is_incognito.load(std::sync::atomic::Ordering::SeqCst)
        && !state.is_paused.load(std::sync::atomic::Ordering::SeqCst)
        && !record.is_leaf_row()
        && crate::context_runtime::retrieve::memory_is_permitted(
            record,
            &state.config.read().blocklist,
        )
        && state.privacy_policy.is_current(stamp)
}

async fn persist_quality_repair(
    state: &AppState,
    before: &MemoryRecord,
    mut after: MemoryRecord,
    stamp: &crate::privacy::policy::PolicyStamp,
    contract: &str,
    source: &crate::memory_review::source::SourceInput,
) -> Result<bool, String> {
    if !repair_allowed(state, before, stamp) {
        return Ok(false);
    }
    crate::memory_review::append_review_history_from_source(
        before,
        &mut after,
        chrono::Utc::now().timestamp_millis(),
        contract,
        source,
    )?;
    let _guard = state.store.source_projection_guard().await;
    let resolved = crate::memory_review::source::resolve_admitted(
        state,
        &before.id,
        stamp,
        chrono::Utc::now().timestamp_millis(),
    )
    .await?;
    let Some((current, now_source)) = resolved else {
        return Ok(false);
    };
    if !repair_allowed(state, &current, stamp) || &now_source != source {
        return Ok(false);
    }
    state
        .store
        .replace_review_if_unchanged_admitted(before, &after)
        .await
        .map_err(|error| error.to_string())
}

async fn resolve_repair_in_range(
    state: &AppState,
    id: &str,
    stamp: &crate::privacy::policy::PolicyStamp,
    start: i64,
    end: i64,
) -> Result<Option<(MemoryRecord, crate::memory_review::source::SourceInput)>, String> {
    let resolved = crate::memory_review::source::resolve_state(
        state,
        id,
        stamp,
        chrono::Utc::now().timestamp_millis(),
    )
    .await?;
    Ok(resolved.filter(|(current, _)| {
        (start..=end).contains(&current.timestamp) && repair_allowed(state, current, stamp)
    }))
}

/// Both manual repair commands share source admission, vector contracts,
/// retained history and a conditional row update. No full-table snapshot writes.
async fn repair_quality_range(
    state: &AppState,
    start: i64,
    end: i64,
    dry_run: bool,
    rebuild_context: bool,
) -> Result<RebuildMemoryContextReport, String> {
    if start > end {
        return Err("start must be <= end".into());
    }
    let stamp = state.privacy_policy.snapshot()?;
    let quality_cfg = state.config.read().memory_quality.clone();
    let embedder = if dry_run {
        None
    } else {
        Some(super::common::shared_embedder()?)
    };
    let mut previews = Vec::new();
    let mut changed = 0usize;
    let mut scanned = 0usize;
    let mut rows = state
        .store
        .stream_review_rows(start, end)
        .await
        .map_err(|error| error.to_string())?;
    while let Some(batch) = rows.try_next().await.map_err(|error| error.to_string())? {
        if !state.privacy_policy.is_current(&stamp) {
            break;
        }
        let mut committed = Vec::with_capacity(batch.len());
        for before in batch {
            if !state.privacy_policy.is_current(&stamp) {
                break;
            }
            if !repair_allowed(state, &before, &stamp) {
                continue;
            }
            scanned += 1;
            let Some((current, source)) =
                resolve_repair_in_range(state, &before.id, &stamp, start, end).await?
            else {
                continue;
            };
            let before = current;
            let mut rebuilt = before.clone();
            if rebuild_context {
                rebuilt.memory_context =
                    derive_rebuild_memory_context(None, &before, None, &source);
            }
            rebuilt.insight_what_happened.clear();
            rebuilt.insight_why_mattered.clear();
            rebuilt.insight_what_changed.clear();
            rebuilt.insight_context_thread.clear();
            rebuilt.insight_spans_json.clear();
            rebuilt.insight_card_confidence = 0.0;
            crate::memory_review::derive_source_insight(&mut rebuilt, &source);
            rebuilt.embedding_text = compose_memory_embedding_document(&rebuilt, None).primary_text;
            rebuilt.search_aliases = regenerate_search_aliases_basic(&rebuilt);
            if rebuild_context {
                rebuilt.storage_outcome =
                    classify_storage_outcome_with_config(&rebuilt, &quality_cfg);
            }
            let different = rebuilt.memory_context != before.memory_context
                || rebuilt.embedding_text != before.embedding_text
                || rebuilt.search_aliases != before.search_aliases
                || rebuilt.storage_outcome != before.storage_outcome
                || rebuilt.insight_what_happened != before.insight_what_happened
                || rebuilt.insight_why_mattered != before.insight_why_mattered
                || rebuilt.insight_what_changed != before.insight_what_changed
                || rebuilt.insight_context_thread != before.insight_context_thread
                || rebuilt.insight_card_confidence != before.insight_card_confidence
                || rebuilt.insight_spans_json != before.insight_spans_json;
            if !different {
                continue;
            }
            if !dry_run {
                // A failed refresh discards this candidate, including its new text;
                // old vectors never silently acquire a different source contract.
                if !crate::memory_review::refresh_review_vectors(&mut rebuilt, embedder) {
                    continue;
                }
                if !persist_quality_repair(
                    state,
                    &before,
                    rebuilt.clone(),
                    &stamp,
                    if rebuild_context {
                        "manual_context_repair_v1"
                    } else {
                        "manual_insight_repair_v1"
                    },
                    &source,
                )
                .await?
                {
                    continue;
                }
                committed.push(rebuilt.clone());
            }
            changed += 1;
            if previews.len() < 80 {
                previews.push(RebuildMemoryPreview {
                    memory_id: rebuilt.id.clone(),
                    before_memory_context: before.memory_context,
                    after_memory_context: rebuilt.memory_context,
                    before_embedding_text: truncate_chars(&before.embedding_text, 240),
                    after_embedding_text: truncate_chars(&rebuilt.embedding_text, 240),
                    before_aliases: before.search_aliases,
                    after_aliases: rebuilt.search_aliases,
                    before_storage_outcome: before.storage_outcome,
                    after_storage_outcome: rebuilt.storage_outcome,
                });
            }
        }
        if !committed.is_empty() {
            if rebuild_context && state.privacy_policy.is_current(&stamp) {
                let _ =
                    context_runtime::sync_memory_records(state, &committed, Some("backfill")).await;
            }
            state.invalidate_memory_derived_caches();
        }
        tokio::task::yield_now().await;
    }
    let report = RebuildMemoryContextReport {
        dry_run,
        start,
        end,
        scanned,
        changed,
        previews,
    };
    state.privacy_policy.publish_if_current(&stamp, || report)
}

#[tauri::command]
pub async fn rebuild_memory_context_for_range(
    state: State<'_, Arc<AppState>>,
    start: i64,
    end: i64,
    dry_run: bool,
) -> Result<RebuildMemoryContextReport, String> {
    repair_quality_range(state.inner().as_ref(), start, end, dry_run, true).await
}

fn result_relevant_for_query(result: &SearchResult, query_ctx: &QueryContext) -> bool {
    let haystack = normalize_debug_text(&format!(
        "{} {} {} {} {} {} {}",
        result.window_title,
        result.snippet,
        result.display_summary,
        result.memory_context,
        result.search_aliases.join(" "),
        result.project,
        result.topic
    ));
    if haystack.is_empty() {
        return false;
    }
    query_ctx
        .expanded_terms
        .iter()
        .filter(|term| term.len() > 1)
        .any(|term| haystack.contains(&normalize_debug_text(term)))
}

#[tauri::command]
pub async fn run_memory_retrieval_eval(
    state: State<'_, Arc<AppState>>,
) -> Result<RetrievalEvalReport, String> {
    let fixture = include_str!("../fixtures/retrieval_eval_queries.jsonc");
    let cases: Vec<RetrievalEvalCase> = serde_json::from_str(fixture)
        .map_err(|err| format!("Invalid retrieval eval fixture: {err}"))?;
    let now = chrono::Utc::now().timestamp_millis();
    let mut rows = Vec::new();
    let mut top1 = 0usize;
    let mut top5 = 0usize;

    for case in cases {
        let query_ctx = QueryContext::from_query(&case.query);
        let hits =
            super::search::run_search_query(state.inner().as_ref(), &case.query, None, None, 5)
                .await?;
        let top_1_relevant = hits
            .first()
            .map(|hit| result_relevant_for_query(hit, &query_ctx))
            .unwrap_or(false);
        let top_5_relevant = hits
            .iter()
            .any(|hit| result_relevant_for_query(hit, &query_ctx));
        if top_1_relevant {
            top1 += 1;
        }
        if top_5_relevant {
            top5 += 1;
        }
        let top = hits.first();
        let top_blob = top
            .map(|hit| {
                normalize_debug_text(&format!(
                    "{} {} {}",
                    hit.window_title,
                    hit.snippet,
                    hit.search_aliases.join(" ")
                ))
            })
            .unwrap_or_default();
        let matched_by_alias = top
            .map(|hit| {
                hit.search_aliases.iter().any(|alias| {
                    let n = normalize_debug_text(alias);
                    !n.is_empty() && query_ctx.expanded_terms.iter().any(|term| n.contains(term))
                })
            })
            .unwrap_or(false);
        let matched_by_prefix = query_ctx
            .prefix_variants
            .iter()
            .any(|prefix| top_blob.contains(prefix));
        let matched_by_fuzzy = query_ctx
            .fuzzy_variants
            .iter()
            .any(|variant| top_blob.contains(variant));
        let matched_by_ngram = query_ctx
            .ngram_variants
            .iter()
            .take(6)
            .any(|gram| top_blob.contains(gram));
        let matched_by_graph = top
            .map(|hit| !hit.related_memory_ids.is_empty() || !hit.extracted_entities.is_empty())
            .unwrap_or(false);
        let matched_by_semantic = top.map(|hit| hit.score >= 0.52).unwrap_or(false);
        let bad_match_reason = if top_5_relevant {
            None
        } else if hits.is_empty() {
            Some("no_results".to_string())
        } else {
            Some("no_query_grounding_in_top_results".to_string())
        };

        rows.push(RetrievalEvalRow {
            category: case.category,
            query: case.query,
            top_1_relevant,
            top_5_relevant,
            matched_by_semantic,
            matched_by_prefix,
            matched_by_fuzzy,
            matched_by_ngram,
            matched_by_graph,
            matched_by_alias,
            query_expansion_terms: query_ctx.expanded_terms,
            bad_match_reason,
            top_memory_id: top.map(|hit| hit.id.clone()),
        });
    }

    Ok(RetrievalEvalReport {
        generated_at: now,
        total_queries: rows.len(),
        top1_hits: top1,
        top5_hits: top5,
        rows,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsightBackfillReport {
    pub changed: usize,
    pub dry_run: bool,
}

/// Re-derive persisted insight columns and `embedding_text` for memories in a time range.
#[tauri::command]
pub async fn backfill_insight_layers_for_range(
    state: State<'_, Arc<AppState>>,
    start: i64,
    end: i64,
    dry_run: bool,
) -> Result<InsightBackfillReport, String> {
    let report = repair_quality_range(state.inner().as_ref(), start, end, dry_run, false).await?;
    Ok(InsightBackfillReport {
        changed: report.changed,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{
        EdgeType, GraphEdge, GraphNode, KnowledgePage, NodeType, StateStore, Store,
    };

    fn inspector_state(path: &std::path::Path) -> AppState {
        let store = Arc::new(Store::new(path).unwrap());
        let state_store = Arc::new(StateStore::new(path).unwrap());
        let graph = crate::graph::GraphStore::new(store.clone());
        AppState::new(
            path.to_path_buf(),
            crate::config::Config::default(),
            store,
            state_store,
            graph,
            None,
        )
    }

    fn inspector_memory(id: &str) -> MemoryRecord {
        MemoryRecord {
            id: id.into(),
            app_name: "Editor".into(),
            window_title: "Release verification".into(),
            snippet: "Reviewed release verification evidence and discussed a conditional rollout."
                .into(),
            clean_text:
                "Reviewed release verification evidence and discussed a conditional rollout.".into(),
            memory_context: "Release verification discussion.".into(),
            raw_evidence: serde_json::json!({"debug_marker":format!("RAW_{id}"),
                "source_evidence": crate::inference::extraction_evidence::source_observations_from_ocr("Reviewed release verification evidence and discussed a conditional rollout.", "Editor")}).to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn dry_run_repairs_cover_multiple_pages_without_writing_or_unbounded_previews() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let rows = (0..130)
            .map(|index| {
                let mut row = inspector_memory(&format!("page-{index:03}"));
                row.timestamp = index + 1;
                row.memory_context = "Some activity".into();
                row
            })
            .collect::<Vec<_>>();
        runtime
            .block_on(state.store.add_batch_preserving_ids(&rows))
            .unwrap();
        let report = runtime
            .block_on(repair_quality_range(&state, 1, 130, true, true))
            .unwrap();
        assert_eq!(report.scanned, 130);
        assert_eq!(report.changed, 130);
        assert_eq!(report.previews.len(), 80);
        let final_row = runtime
            .block_on(state.store.get_memory_by_id("page-129"))
            .unwrap()
            .unwrap();
        assert_eq!(
            final_row.memory_context, "Some activity",
            "preview leaves source intact"
        );
        let narrower = runtime
            .block_on(repair_quality_range(&state, 65, 66, true, true))
            .unwrap();
        assert_eq!(narrower.scanned, 2);
        assert!(narrower
            .previews
            .iter()
            .all(|row| matches!(row.memory_id.as_str(), "page-064" | "page-065")));
    }

    #[test]
    fn repair_rechecks_current_parent_range_after_snapshot() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let mut row = inspector_memory("moving");
        row.timestamp = 15;
        row.timestamp_start = 15;
        row.timestamp_end = 15;
        runtime
            .block_on(state.store.add_batch_preserving_ids(&[row]))
            .unwrap();
        let mut stream = runtime
            .block_on(state.store.stream_review_rows(10, 20))
            .unwrap();
        let snapshot = runtime.block_on(stream.try_next()).unwrap().unwrap();
        assert_eq!(snapshot[0].timestamp, 15);
        let stamp = state.privacy_policy.snapshot().unwrap();
        for (timestamp, admitted) in [(9, false), (10, true), (20, true), (21, false)] {
            let before = runtime
                .block_on(state.store.get_memory_by_id("moving"))
                .unwrap()
                .unwrap();
            let mut moved = before.clone();
            moved.timestamp = timestamp;
            moved.timestamp_start = timestamp;
            moved.timestamp_end = timestamp;
            runtime
                .block_on(state.store.delete_memory_by_id("moving"))
                .unwrap();
            runtime
                .block_on(state.store.add_batch_preserving_ids(&[moved]))
                .unwrap();
            let result = runtime
                .block_on(resolve_repair_in_range(
                    &state,
                    &snapshot[0].id,
                    &stamp,
                    10,
                    20,
                ))
                .unwrap();
            assert_eq!(result.is_some(), admitted, "timestamp {timestamp}");
        }
    }

    #[test]
    fn repair_uses_retained_source_without_copying_neighbor_or_inferred_intent() {
        let mut current = inspector_memory("current");
        current.memory_context = "Some activity".into();
        current.user_intent = "INFERRED_OWNERSHIP".into();
        let mut neighbor = inspector_memory("neighbor");
        neighbor.session_id = current.session_id.clone();
        neighbor.memory_context = "PRIVATE_NEIGHBOR_CONTEXT".into();
        let source = crate::memory_review::source::host_source(&current)
            .unwrap()
            .unwrap();
        let repaired =
            derive_rebuild_memory_context(Some(&neighbor), &current, Some(&neighbor), &source);
        assert_eq!(repaired, source.text);
        assert!(!repaired.contains("PRIVATE_"));
        assert!(!repaired.contains("INFERRED_"));
    }

    #[test]
    fn manual_repair_does_not_use_compacted_generated_text_and_rejects_swept_source() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let now = chrono::Utc::now().timestamp_millis();
        let mut record = inspector_memory("source");
        record.timestamp = now;
        record.raw_evidence = "{}".into();
        record.clean_text = "Generated summary: the release shipped.".into();
        record.memory_context = "Some activity".into();
        record.source_type = "screen".into();
        runtime
            .block_on(state.store.add_batch_preserving_ids(&[record]))
            .unwrap();
        runtime
            .block_on(state.store.put_verbatim(&[crate::storage::VerbatimEntry {
                memory_id: "source".into(),
                text: "The actual source says do not ship the release.".into(),
                captured_at: now,
            }]))
            .unwrap();
        let before = runtime
            .block_on(state.store.get_memory_by_id("source"))
            .unwrap()
            .unwrap();
        let stamp = state.privacy_policy.snapshot().unwrap();
        let (_, source) = runtime
            .block_on(crate::memory_review::source::resolve_state(
                &state, "source", &stamp, now,
            ))
            .unwrap()
            .unwrap();
        let candidate = derive_rebuild_memory_context(None, &before, None, &source);
        assert_eq!(candidate, "The actual source says do not ship the release.");
        let mut after = before.clone();
        after.memory_context = candidate;
        runtime.block_on(state.store.delete_all_verbatim()).unwrap();
        assert!(!runtime
            .block_on(persist_quality_repair(
                &state,
                &before,
                after,
                &stamp,
                "test_repair",
                &source
            ))
            .unwrap());
        let current = runtime
            .block_on(state.store.get_memory_by_id("source"))
            .unwrap()
            .unwrap();
        assert_eq!(current.memory_context, before.memory_context);
        assert_eq!(current.clean_text, before.clean_text);
    }

    #[test]
    fn repair_candidate_cannot_replace_a_newer_description_or_recreate_a_deleted_source() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        runtime
            .block_on(
                state
                    .store
                    .add_batch_preserving_ids(&[inspector_memory("source")]),
            )
            .unwrap();
        let before = runtime
            .block_on(state.store.get_memory_by_id("source"))
            .unwrap()
            .unwrap();
        let stamp = state.privacy_policy.snapshot().unwrap();
        let mut newer = before.clone();
        newer.memory_context = "A newer interpretation with retained history.".into();
        assert!(runtime
            .block_on(state.store.replace_review_if_unchanged(&before, &newer))
            .unwrap());
        let mut candidate = before.clone();
        candidate.memory_context = "Stale repair".into();
        assert!(!runtime
            .block_on(persist_quality_repair(
                &state,
                &before,
                candidate.clone(),
                &stamp,
                "test_repair",
                &crate::memory_review::source::host_source(&before)
                    .unwrap()
                    .unwrap(),
            ))
            .unwrap());
        let current = runtime
            .block_on(state.store.get_memory_by_id("source"))
            .unwrap()
            .unwrap();
        assert_eq!(current.memory_context, newer.memory_context);
        runtime
            .block_on(state.store.delete_memory_by_id("source"))
            .unwrap();
        assert!(!runtime
            .block_on(persist_quality_repair(
                &state,
                &before,
                candidate,
                &stamp,
                "test_repair",
                &crate::memory_review::source::host_source(&before)
                    .unwrap()
                    .unwrap(),
            ))
            .unwrap());
        assert!(runtime
            .block_on(state.store.get_memory_by_id("source"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn repair_preserves_prior_description_and_rejects_private_mode_aba() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        runtime
            .block_on(
                state
                    .store
                    .add_batch_preserving_ids(&[inspector_memory("source")]),
            )
            .unwrap();
        let before = runtime
            .block_on(state.store.get_memory_by_id("source"))
            .unwrap()
            .unwrap();
        let old_stamp = state.privacy_policy.snapshot().unwrap();
        state.set_incognito(true);
        state.set_incognito(false);
        let mut after = before.clone();
        after.memory_context = "Repaired interpretation.".into();
        assert!(!runtime
            .block_on(persist_quality_repair(
                &state,
                &before,
                after.clone(),
                &old_stamp,
                "test_repair",
                &crate::memory_review::source::host_source(&before)
                    .unwrap()
                    .unwrap(),
            ))
            .unwrap());
        let stamp = state.privacy_policy.snapshot().unwrap();
        assert!(runtime
            .block_on(persist_quality_repair(
                &state,
                &before,
                after,
                &stamp,
                "test_repair",
                &crate::memory_review::source::host_source(&before)
                    .unwrap()
                    .unwrap(),
            ))
            .unwrap());
        let current = runtime
            .block_on(state.store.get_memory_by_id("source"))
            .unwrap()
            .unwrap();
        let raw: Value = serde_json::from_str(&current.raw_evidence).unwrap();
        assert_eq!(
            raw["review_history"][0]["previous"]["memory_context"],
            before.memory_context
        );
        assert_eq!(current.clean_text, before.clean_text);
    }

    #[test]
    fn stamped_inspector_refuses_during_erasure_and_returns_a_fresh_generation() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        runtime
            .block_on(
                state
                    .store
                    .add_batch_preserving_ids(&[inspector_memory("visible")]),
            )
            .unwrap();
        let first = runtime
            .block_on(memory_debug_inspector_stamped(&state, "visible", None))
            .unwrap();
        let mutation = state.privacy_policy.begin_destructive();
        assert!(runtime
            .block_on(memory_debug_inspector_stamped(&state, "visible", None))
            .is_err());
        mutation.finish();
        let second = runtime
            .block_on(memory_debug_inspector_stamped(&state, "visible", None))
            .unwrap();
        assert_ne!(first.policy_stamp, second.policy_stamp);
    }

    #[test]
    fn debug_inspector_reports_review_backlog_counts() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let mut rows = vec![];
        for (id, status) in [
            ("pending-a", "pending"),
            ("pending-b", "pending"),
            ("visual-a", "pending_visual_semantics"),
            ("failed-a", "review_failed"),
            ("reviewed-a", "reviewed_local"),
        ] {
            let mut row = inspector_memory(id);
            row.enrichment_status = status.into();
            rows.push(row);
        }
        runtime
            .block_on(state.store.add_batch_preserving_ids(&rows))
            .unwrap();

        let inspector = runtime
            .block_on(memory_debug_inspector(&state, "pending-a", None))
            .unwrap();
        assert_eq!(inspector.review_backlog.pending, 2);
        assert_eq!(inspector.review_backlog.pending_visual_semantics, 1);
        assert_eq!(inspector.review_backlog.review_failed, 1);
    }

    #[test]
    fn debug_inspector_refuses_merged_history_and_preserves_stored_record() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let mut standalone = inspector_memory("standalone");
        let mut standalone_raw: Value = serde_json::from_str(&standalone.raw_evidence).unwrap();
        standalone_raw["review_history"] = serde_json::json!([{
            "previous":{"memory_context":"BLOCKED_NEIGHBOR from earlier repair"}
        }]);
        standalone.raw_evidence = standalone_raw.to_string();
        standalone.memory_context = "Current authorized source description.".into();
        let mut merged = inspector_memory("merged");
        merged.consolidated_from = vec!["old-private".into()];
        merged.raw_evidence = serde_json::json!({"review_history":[{"previous":{"memory_context":"PRIVATE_HISTORY"}}]}).to_string();
        runtime
            .block_on(state.store.add_batch_preserving_ids(&[standalone, merged]))
            .unwrap();
        let visible = runtime
            .block_on(memory_debug_inspector_stamped(&state, "standalone", None))
            .unwrap();
        let visible_json = serde_json::to_string(&visible).unwrap();
        assert!(visible_json.contains("Current authorized source description."));
        assert!(visible_json.contains("Reviewed release verification evidence"));
        assert!(!visible_json.contains("BLOCKED_NEIGHBOR"));
        assert!(visible.raw_ocr_evidence["parsed_raw_evidence"]
            .get("review_history")
            .is_none());
        assert!(visible.visual_semantics.get("review_history").is_none());
        let standalone_stored = runtime
            .block_on(state.store.get_memory_by_id("standalone"))
            .unwrap()
            .unwrap();
        assert!(standalone_stored.raw_evidence.contains("BLOCKED_NEIGHBOR"));
        assert!(runtime
            .block_on(memory_debug_inspector_stamped(&state, "merged", None))
            .is_err());
        assert!(runtime
            .block_on(memory_debug_inspector_stamped(&state, "old-private", None))
            .is_err());
        let stored = runtime
            .block_on(state.store.get_memory_by_id("merged"))
            .unwrap()
            .unwrap();
        assert!(stored.raw_evidence.contains("PRIVATE_HISTORY"));
    }

    #[test]
    fn debug_inspector_never_returns_malformed_raw_history() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let mut record = inspector_memory("malformed");
        record.raw_evidence = r#"{"review_history": "BLOCKED_NEIGHBOR""#.into();
        runtime
            .block_on(state.store.add_batch_preserving_ids(&[record]))
            .unwrap();
        let inspector = runtime
            .block_on(memory_debug_inspector_stamped(&state, "malformed", None))
            .unwrap();
        assert!(!serde_json::to_string(&inspector)
            .unwrap()
            .contains("BLOCKED_NEIGHBOR"));
        assert!(inspector_evidence_json(r#"{"review_history": "BLOCKED_NEIGHBOR""#).is_none());
        assert!(inspector_evidence_json(r#""BLOCKED_NEIGHBOR""#).is_none());
    }

    #[test]
    fn debug_inspector_rejects_excluded_and_unknown_seeds_before_raw_details() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let kinds = [
            "blocked-app",
            "blocked-title",
            "blocked-url",
            "deleted",
            "internal",
            "low-signal",
        ];
        let mut rows = vec![inspector_memory("visible")];
        for kind in kinds {
            let mut row = inspector_memory(kind);
            match kind {
                "blocked-app" => row.app_name = "PrivateWorkspace".into(),
                "blocked-title" => row.window_title = "PrivateWorkspace notes".into(),
                "blocked-url" => row.url = Some("https://privateworkspace.example/notes".into()),
                "deleted" => row.is_soft_deleted = true,
                "internal" => row.bundle_id = Some("com.fndr.app".into()),
                "low-signal" => row.storage_outcome = "visual_semantics_failed".into(),
                _ => unreachable!(),
            }
            rows.push(row);
        }
        runtime
            .block_on(state.store.add_batch_preserving_ids(&rows))
            .unwrap();
        state.config.write().blocklist = vec!["privateworkspace".into()];
        let visible = runtime
            .block_on(memory_debug_inspector(&state, "visible", None))
            .unwrap();
        assert_eq!(visible.memory_id, "visible");
        assert!(visible.raw_ocr_evidence.to_string().contains("RAW_visible"));
        for id in kinds.into_iter().chain(["missing"]) {
            let result = runtime.block_on(memory_debug_inspector(&state, id, None));
            assert!(
                result.is_err(),
                "excluded seed {id} exposed inspector: {result:?}"
            );
        }
    }

    #[test]
    fn debug_inspector_filters_graph_and_knowledge_by_all_backing_memories() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let mut seed = inspector_memory("visible");
        seed.graph_node_ids = vec![
            "memory:blocked".into(),
            "memory:deleted".into(),
            "memory:missing".into(),
            "activity:visible".into(),
            "activity:blocked".into(),
            "entity:unprovenanced".into(),
            "entity:mixed".into(),
            "entity:malformed".into(),
        ];
        seed.graph_edge_ids = vec!["edge:metadata-blocked".into()];
        let mut blocked = inspector_memory("blocked");
        blocked.app_name = "PrivateWorkspace".into();
        let mut deleted = inspector_memory("deleted");
        deleted.is_soft_deleted = true;
        runtime
            .block_on(
                state
                    .store
                    .add_batch_preserving_ids(&[seed, blocked, deleted]),
            )
            .unwrap();
        let node = |id: &str, label: &str, metadata: Value| GraphNode {
            id: id.into(),
            node_type: NodeType::Entity,
            label: label.into(),
            created_at: 1,
            metadata,
        };
        runtime
            .block_on(state.store.upsert_nodes(&[
                node("memory:visible", "Visible memory", serde_json::json!({})),
                node(
                    "activity:visible",
                    "Visible activity",
                    serde_json::json!({"memory_id":"visible"}),
                ),
                node(
                    "memory:blocked",
                    "PRIVATE_BLOCKED_LABEL",
                    serde_json::json!({}),
                ),
                node(
                    "memory:deleted",
                    "PRIVATE_DELETED_LABEL",
                    serde_json::json!({}),
                ),
                node(
                    "memory:missing",
                    "PRIVATE_MISSING_LABEL",
                    serde_json::json!({}),
                ),
                node(
                    "activity:blocked",
                    "PRIVATE_ACTIVITY_LABEL",
                    serde_json::json!({"memory_id":"blocked"}),
                ),
                node(
                    "entity:unprovenanced",
                    "PRIVATE_UNKNOWN_SOURCE_LABEL",
                    serde_json::json!({}),
                ),
                node(
                    "entity:mixed",
                    "PRIVATE_MIXED_BACKING",
                    serde_json::json!({"memory_ids":["visible", "blocked"]}),
                ),
                node(
                    "entity:malformed",
                    "PRIVATE_MALFORMED_BACKING",
                    serde_json::json!({"memory_id":42}),
                ),
            ]))
            .unwrap();
        let edge = |id: &str, source: &str, target: &str, metadata: Value| GraphEdge {
            id: id.into(),
            source: source.into(),
            target: target.into(),
            edge_type: EdgeType::InformedBy,
            timestamp: 1,
            metadata,
        };
        runtime
            .block_on(state.store.upsert_edges(&[
                edge(
                    "edge:visible",
                    "activity:visible",
                    "memory:visible",
                    serde_json::json!({"reason":"visible source"}),
                ),
                edge(
                    "edge:blocked",
                    "memory:visible",
                    "memory:blocked",
                    serde_json::json!({"summary":"PRIVATE_EDGE_METADATA"}),
                ),
                edge(
                    "edge:metadata-blocked",
                    "memory:visible",
                    "activity:visible",
                    serde_json::json!({"memory_id":"blocked", "summary":"PRIVATE_METADATA_ONLY"}),
                ),
            ]))
            .unwrap();
        let page = |id: &str, title: &str, ids: &[&str]| KnowledgePage {
            page_id: id.into(),
            title: title.into(),
            supporting_memory_ids: ids.iter().map(|id| (*id).into()).collect(),
            ..Default::default()
        };
        runtime
            .block_on(state.store.upsert_knowledge_pages(&[
                page("page-visible", "Visible knowledge", &["visible"]),
                page(
                    "page-blocked",
                    "PRIVATE_KNOWLEDGE_BLOCKED",
                    &["visible", "blocked"],
                ),
                page(
                    "page-deleted",
                    "PRIVATE_KNOWLEDGE_DELETED",
                    &["visible", "deleted"],
                ),
                page(
                    "page-missing",
                    "PRIVATE_KNOWLEDGE_MISSING",
                    &["visible", "missing"],
                ),
            ]))
            .unwrap();
        state.config.write().blocklist = vec!["privateworkspace".into()];
        let inspected = runtime
            .block_on(memory_debug_inspector(&state, "visible", None))
            .unwrap();
        let encoded = serde_json::to_string(&inspected).unwrap();
        assert!(
            !encoded.contains("PRIVATE_"),
            "excluded backing content leaked: {encoded}"
        );
        assert_eq!(inspected.graph.nodes.len(), 2);
        assert_eq!(inspected.graph.edges.len(), 1);
        assert_eq!(inspected.graph.edges[0]["id"], "edge:visible");
        assert_eq!(inspected.related_knowledge_pages.len(), 1);
        assert_eq!(
            inspected.related_knowledge_pages[0]["page_id"],
            "page-visible"
        );
    }

    #[test]
    fn debug_inspector_backing_alias_resolution_is_visible_and_bounded() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = inspector_state(dir.path());
        let aliases: Vec<String> = (0..65).map(|i| format!("old-{i:03}")).collect();
        let mut visible = inspector_memory("visible");
        visible.consolidated_from = aliases.clone();
        let mut blocked = inspector_memory("blocked");
        blocked.app_name = "PrivateWorkspace".into();
        blocked.consolidated_from = vec!["blocked-old".into()];
        runtime
            .block_on(state.store.add_batch_preserving_ids(&[visible, blocked]))
            .unwrap();
        let blocklist = vec!["privateworkspace".into()];
        let resolved = runtime
            .block_on(visible_backing_ids(
                &state,
                vec![aliases[0].clone(), "blocked-old".into()],
                &blocklist,
            ))
            .unwrap();
        assert_eq!(resolved, HashSet::from([aliases[0].clone()]));
        let ids = aliases.iter().cloned().chain(["visible".into()]).collect();
        let bounded = runtime
            .block_on(visible_backing_ids(&state, ids, &blocklist))
            .unwrap();
        assert_eq!(
            bounded.len(),
            65,
            "64 alias resolutions plus the directly found canonical row"
        );
        assert!(bounded.contains("visible") && bounded.contains("old-063"));
        assert!(
            !bounded.contains("old-064"),
            "unresolved aliases fail closed after the cap"
        );
    }
}
