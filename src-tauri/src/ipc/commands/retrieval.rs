//! Phase 4 Tauri commands for the agentic-graph-rag pipeline.
//!
//! Each command is a thin wrapper around `context_runtime::run_query` or an
//! existing handler that the new `fndr.*` namespace re-exposes.

use crate::context_runtime::answer_run::{self, ConversationScope, RunKey, RunRegistry};
use crate::context_runtime::context_pack::ComposedAnswer;
use crate::context_runtime::{run_query, ComposeMode};
use crate::search::MemoryCard;
use crate::AppState;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::State;

const DEFAULT_LIMIT: usize = 12;
static ANSWER_RUNS: Lazy<RunRegistry> = Lazy::new(RunRegistry::default);

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FndrSearchResponse {
    pub query: String,
    pub cards: Vec<MemoryCard>,
}

#[tauri::command]
pub async fn fndr_search(
    state: State<'_, Arc<AppState>>,
    query: String,
    limit: Option<usize>,
) -> Result<FndrSearchResponse, String> {
    let answer = run_query(
        state.inner(),
        &query,
        limit.unwrap_or(DEFAULT_LIMIT),
        ComposeMode::Cards,
    )
    .await?;
    crate::telemetry::runtime_metrics::bump("fndr.mcp.search.calls");
    Ok(FndrSearchResponse {
        query: answer.query,
        cards: answer.cards,
    })
}

#[tauri::command]
pub async fn fndr_answer(
    state: State<'_, Arc<AppState>>,
    query: String,
    limit: Option<usize>,
) -> Result<ComposedAnswer, String> {
    let result = run_query(
        state.inner(),
        &query,
        limit.unwrap_or(DEFAULT_LIMIT),
        ComposeMode::Answer,
    )
    .await;
    crate::telemetry::runtime_metrics::bump("fndr.mcp.answer.calls");
    result
}

#[derive(Serialize)]
pub struct ScopedAnswer {
    #[serde(flatten)]
    answer: ComposedAnswer,
    conversation_scope: ConversationScope,
    policy_stamp: crate::privacy::policy::PolicyStamp,
    observations: Vec<crate::context_runtime::claim_support::Observation>,
    observations_only: bool,
}

#[tauri::command]
pub fn fndr_answer_register(
    window: tauri::WebviewWindow,
    chat_id: String,
    run_id: String,
) -> Result<String, String> {
    ANSWER_RUNS.register(
        RunKey {
            window: window.label().to_string(),
            chat: chat_id,
            run: run_id,
        },
        Instant::now() + Duration::from_secs(60),
    )
}

#[tauri::command]
pub async fn fndr_answer_run(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    query: String,
    limit: Option<usize>,
    chat_id: String,
    run_id: String,
    ticket: String,
    scope: Option<ConversationScope>,
) -> Result<ScopedAnswer, String> {
    let key = RunKey {
        window: window.label().to_string(),
        chat: chat_id,
        run: run_id,
    };
    let guard = ANSWER_RUNS.start(key, &ticket)?;
    let stamp = state.privacy_policy.snapshot()?;
    state
        .privacy_policy
        .bind_cancel(&stamp, &guard.control.cancelled)?;
    let (retrieval_query, next_scope) = answer_run::scoped_query(&query, scope.as_ref())?;
    let observations_only =
        crate::context_runtime::claim_support::needs_observations(&query, &retrieval_query);
    let source_request = query
        .trim()
        .trim_end_matches('.')
        .eq_ignore_ascii_case("open the implementation");
    let mut result = tokio::select! {
        result = crate::context_runtime::run_query_controlled(
            state.inner(), &query, &retrieval_query, limit.unwrap_or(DEFAULT_LIMIT).min(50),
            if observations_only || source_request { ComposeMode::Cards } else { ComposeMode::Answer }, Some(&guard.control),
        ) => result?,
        _ = guard.control.until_stopped() => return Err(guard.control.check().unwrap_err()),
    };
    let observations = if observations_only {
        let ids = result
            .cards
            .iter()
            .map(|card| card.id.clone())
            .collect::<Vec<_>>();
        let mut records = tokio::select! {
            records = state.store.get_memories_by_ids(&ids) => records.map_err(|error| error.to_string())?,
            _ = guard.control.until_stopped() => return Err(guard.control.check().unwrap_err()),
        };
        let blocklist = state.config.read().blocklist.clone();
        records.retain(|_, record| {
            crate::context_runtime::retrieve::memory_is_visible(record, &blocklist)
        });
        crate::context_runtime::claim_support::observations(
            &result.evidence,
            &result.cards,
            &records,
            &next_scope.user_intent,
            &query,
            &blocklist,
        )
    } else {
        Vec::new()
    };
    if source_request {
        result.answer = "Sources matching the request are shown below. Opening a source checks its current availability.".into();
    } else if observations_only {
        result.answer =
            crate::context_runtime::claim_support::message(&query, &observations).into();
    }
    state.privacy_policy.publish_if_current(&stamp, || {
        guard.finish()?;
        Ok(ScopedAnswer {
            answer: result,
            conversation_scope: next_scope,
            policy_stamp: stamp.clone(),
            observations,
            observations_only: observations_only || source_request,
        })
    })?
}

#[tauri::command]
pub fn fndr_answer_stop(window: tauri::WebviewWindow, chat_id: String, run_id: String) {
    ANSWER_RUNS.stop(RunKey {
        window: window.label().to_string(),
        chat: chat_id,
        run: run_id,
    });
}

#[tauri::command]
pub async fn fndr_build_context_pack(
    state: State<'_, Arc<AppState>>,
    query: String,
    session_id: Option<String>,
    project: Option<String>,
    budget_tokens: Option<u32>,
) -> Result<crate::storage::ContextPack, String> {
    let request = crate::context_runtime::ContextRequest {
        query,
        session_id,
        project,
        agent_type: String::new(),
        active_files: Vec::new(),
        budget_tokens: budget_tokens.unwrap_or(0),
    };
    crate::telemetry::runtime_metrics::bump("fndr.mcp.build_context_pack.calls");
    crate::context_runtime::build_context_pack(state.inner(), request).await
}

#[tauri::command]
pub async fn fndr_get_memory_source_statements(
    state: State<'_, Arc<AppState>>,
    memory_id: String,
) -> Result<Vec<crate::context_runtime::context_pack::SourceStatementRef>, String> {
    crate::context_runtime::memory_source_statements(state.inner(), &memory_id).await
}

#[tauri::command]
pub async fn fndr_get_related_memories(
    state: State<'_, Arc<AppState>>,
    memory_id: String,
    limit: Option<usize>,
) -> Result<Vec<MemoryCard>, String> {
    crate::telemetry::runtime_metrics::bump("fndr.mcp.get_related_memories.calls");
    crate::context_runtime::related_memories(state.inner(), &memory_id, limit.unwrap_or(8)).await
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Default)]
pub struct FndrQualityStatus {
    pub stored_count: u64,
    pub dropped_count: u64,
    pub flagged_count: u64,
}

#[tauri::command]
pub async fn fndr_quality_status(
    state: State<'_, Arc<AppState>>,
) -> Result<FndrQualityStatus, String> {
    crate::telemetry::runtime_metrics::bump("fndr.mcp.quality_status.calls");
    Ok(FndrQualityStatus {
        stored_count: state.capture_stats.total_stored(),
        dropped_count: state
            .frames_dropped
            .load(std::sync::atomic::Ordering::Relaxed),
        flagged_count: 0,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FndrTimelineEntry {
    pub memory_id: String,
    pub timestamp: i64,
    pub snippet: String,
}

#[tauri::command]
pub async fn fndr_timeline(
    state: State<'_, Arc<AppState>>,
    limit: Option<usize>,
    project: Option<String>,
) -> Result<Vec<FndrTimelineEntry>, String> {
    crate::telemetry::runtime_metrics::bump("fndr.mcp.timeline.calls");
    let events = state
        .store
        .list_activity_events(limit.unwrap_or(20), project.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    Ok(events
        .into_iter()
        .map(|e| FndrTimelineEntry {
            memory_id: e.memory_id,
            timestamp: e.end_time,
            snippet: e.title,
        })
        .collect())
}
