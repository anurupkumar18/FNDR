//! Source erasure also invalidates derivatives whose ownership is incomplete.
//! Every entry point here requires the parent Store write-admission guard.

use super::*;
use lancedb::query::QueryExecutionOptions;

fn contains_reference(value: &serde_json::Value, references: &HashSet<String>) -> bool {
    match value {
        serde_json::Value::String(value) => references.contains(value),
        serde_json::Value::Array(values) => {
            values.iter().any(|v| contains_reference(v, references))
        }
        serde_json::Value::Object(values) => {
            values.values().any(|v| contains_reference(v, references))
        }
        _ => false,
    }
}

async fn delete_referencing_rows(
    table: &Table,
    key: &str,
    payload: &str,
    references: &HashSet<String>,
    empty_is_unknown: bool,
    incident_edges: Option<&Table>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut options = QueryExecutionOptions::default();
    options.max_batch_length = 64;
    let mut stream = table
        .query()
        .select(Select::columns(&[key, payload]))
        .execute_with_options(options)
        .await?;
    while let Some(batch) = stream.try_next().await? {
        let ids = batch
            .column_by_name(key)
            .and_then(|c| c.as_any().downcast_ref::<StringArray>())
            .ok_or("Missing derivative identifier column")?;
        let values = batch
            .column_by_name(payload)
            .and_then(|c| c.as_any().downcast_ref::<StringArray>())
            .ok_or("Missing derivative source column")?;
        let mut page_ids = Vec::new();
        for i in 0..batch.num_rows() {
            let value = serde_json::from_str::<serde_json::Value>(values.value(i));
            let erase = match value {
                Ok(value) => {
                    contains_reference(&value, references)
                        || (empty_is_unknown && value.as_array().is_none_or(|v| v.is_empty()))
                }
                // An unreadable derived row cannot prove independent ownership.
                Err(_) => true,
            };
            if erase {
                page_ids.push(ids.value(i).to_string());
            }
        }
        // Delete incident edges first, so a failed write remains retryable
        // from the still-present node. Neither scan nor deletion accumulates IDs.
        if let Some(edges) = incident_edges {
            if let (Some(source), Some(target)) = (
                build_string_match_filter("source_id", &page_ids),
                build_string_match_filter("target_id", &page_ids),
            ) {
                edges.delete(&format!("({source}) OR ({target})")).await?;
            }
        }
        if let Some(filter) = build_string_match_filter(key, &page_ids) {
            table.delete(&filter).await?;
        }
    }
    Ok(())
}

impl Store {
    async fn clear_unattributed_projection_caches_locked(
        &self,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // These caches omit or cap dependencies. Selective redaction cannot
        // establish that a shared summary/name no longer contains erased text.
        for (table, key) in [
            (&self.project_contexts_table, "id"),
            (&self.context_packs_table, "id"),
            (&self.context_deltas_table, "id"),
            (&self.entity_aliases_table, "alias_key"),
            (&self.knowledge_pages_table, "page_id"),
            (&self.edges_table, "id"),
            (&self.nodes_table, "id"),
        ] {
            table.delete(&format!("{key} IS NOT NULL")).await?;
        }
        Ok(())
    }

    pub(super) async fn erase_memory_projections_locked(
        &self,
        memory_ids: &[String],
    ) -> Result<(), Box<dyn std::error::Error>> {
        if memory_ids.is_empty() {
            return Ok(());
        }
        let mut references = HashSet::new();
        for id in memory_ids {
            references.insert(id.clone());
            references.insert(format!("event:{id}"));
            references.insert(format!("evidence:{id}"));
        }
        self.clear_unattributed_projection_caches_locked().await?;
        delete_referencing_rows(
            &self.activity_events_table,
            "id",
            "payload_json",
            &references,
            false,
            None,
        )
        .await?;
        delete_referencing_rows(
            &self.decision_ledger_table,
            "id",
            "payload_json",
            &references,
            false,
            None,
        )
        .await?;
        // Remove the entire shared node: its label/metadata may have come from
        // the erased contributor, even when other source IDs remain.
        delete_referencing_rows(
            &self.graph_nodes_table,
            "id",
            "source_memory_ids",
            &references,
            true,
            Some(&self.graph_edges_table),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn clear_memory_projections_locked(
        &self,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.clear_unattributed_projection_caches_locked().await?;
        for table in [
            &self.activity_events_table,
            &self.decision_ledger_table,
            &self.graph_nodes_table,
            &self.graph_edges_table,
        ] {
            table.delete("id IS NOT NULL").await?;
        }
        Ok(())
    }
}
