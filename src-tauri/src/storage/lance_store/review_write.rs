//! Conditional maintenance updates cannot insert a forgotten row.

use super::*;
use arrow_array::{BooleanArray, FixedSizeListArray, ListArray, UInt32Array};
use arrow_schema::DataType;

impl Store {
    /// A bounded scheduling scan; offsets may shift after compaction. Row claims,
    /// not this best-effort cursor, determine whether work may run again.
    pub(crate) async fn scan_review_rows(
        &self,
        start_ms: i64,
        end_ms: i64,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, Box<dyn std::error::Error>> {
        let mut filters = vec!["is_soft_deleted = false".to_string()];
        // The pinned SQL planner parses the negated i64 minimum through f64.
        // Unbounded endpoints need no predicate and avoid that precision loss.
        if start_ms != i64::MIN { filters.push(format!("timestamp >= {start_ms}")); }
        if end_ms != i64::MAX { filters.push(format!("timestamp <= {end_ms}")); }
        let batches: Vec<RecordBatch> = self
            .table
            .query()
            .only_if(filters.join(" AND "))
            .offset(offset)
            .limit(limit.min(64))
            .execute()
            .await?
            .try_collect()
            .await?;
        Ok(batches.iter().flat_map(batch_to_memory_records).collect())
    }

    /// One Lance UPDATE checks the observed row and changes only revised columns.
    /// It has no insert branch: deletion and competing edits win over stale review.
    pub(crate) async fn replace_review_if_unchanged(
        &self,
        before: &MemoryRecord,
        after: &MemoryRecord,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        if before.id.is_empty() || before.id != after.id || before.is_soft_deleted {
            return Err("Invalid review memory identity".into());
        }
        let old = records_to_batch(&[before.clone()])?;
        // Callers supply a complete derivative; re-normalizing here could alter source fields.
        let new = records_to_batch(&[after.clone()])?;
        let mut conditions = Vec::new();
        let mut changes = Vec::new();
        for (index, field) in old.schema().fields().iter().enumerate() {
            let name = field.name();
            // Reads may touch these while review is running. Never overwrite them.
            if matches!(name.as_str(), "last_accessed_at" | "decay_score") {
                continue;
            }
            let previous = old.column(index);
            let next = new.column(index);
            let changed = previous.to_data() != next.to_data();
            // Unchanged vectors do not affect model input and are not overwritten.
            if !changed && matches!(field.data_type(), DataType::FixedSizeList(_, _)) {
                continue;
            }
            conditions.push(if previous.is_null(0) {
                format!("{name} IS NULL")
            } else if matches!(field.data_type(), DataType::List(_))
                && previous
                    .as_any()
                    .downcast_ref::<ListArray>()
                    .unwrap()
                    .value(0)
                    .is_empty()
            {
                format!("array_length({name}) = 0")
            } else {
                format!("{name} = {}", value_sql(previous.as_ref(), 0)?)
            });
            if changed {
                changes.push((name.clone(), value_sql(next.as_ref(), 0)?));
            }
        }
        if changes.is_empty() {
            return Ok(false);
        }
        let mut update = self.table.update().only_if(balanced_and(&conditions));
        for (name, value) in changes {
            update = update.column(name, value);
        }
        let applied = update.execute().await?.rows_updated > 0;
        if applied {
            self.rows_since_fts_optimize
                .fetch_add(1, AtomicOrdering::Relaxed);
            self.build_fts_indexes_after_write().await;
        }
        Ok(applied)
    }
}

// Flat conjunctions produce a deeply recursive SQL AST for wide memory rows.
fn balanced_and(conditions: &[String]) -> String {
    if conditions.len() == 1 {
        return conditions[0].clone();
    }
    let middle = conditions.len() / 2;
    format!(
        "({} AND {})",
        balanced_and(&conditions[..middle]),
        balanced_and(&conditions[middle..])
    )
}

fn value_sql(array: &dyn Array, index: usize) -> Result<String, Box<dyn std::error::Error>> {
    if array.is_null(index) {
        return Ok("NULL".into());
    }
    Ok(match array.data_type() {
        DataType::Utf8 => format!(
            "'{}'",
            sql_escape(
                array
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .unwrap()
                    .value(index)
            )
        ),
        DataType::Int64 => array
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(index)
            .to_string(),
        DataType::UInt32 => array
            .as_any()
            .downcast_ref::<UInt32Array>()
            .unwrap()
            .value(index)
            .to_string(),
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .unwrap()
            .value(index)
            .to_string(),
        DataType::Float32 => {
            let value = array
                .as_any()
                .downcast_ref::<Float32Array>()
                .unwrap()
                .value(index);
            if !value.is_finite() {
                return Err("Non-finite review value".into());
            }
            format!("CAST({value:?} AS FLOAT)")
        }
        DataType::List(_) | DataType::FixedSizeList(_, _) => {
            let values = if let Some(list) = array.as_any().downcast_ref::<ListArray>() {
                list.value(index)
            } else {
                array
                    .as_any()
                    .downcast_ref::<FixedSizeListArray>()
                    .unwrap()
                    .value(index)
            };
            // Lance 4's empty SQL literal calls Arrow concat with no arrays.
            // A typed empty slice avoids that planner defect.
            if values.is_empty() && values.data_type() == &DataType::Utf8 {
                return Ok("array_slice([''], 1, 0)".into());
            }
            let items = (0..values.len())
                .map(|i| value_sql(values.as_ref(), i))
                .collect::<Result<Vec<_>, _>>()?;
            format!("[{}]", items.join(", "))
        }
        other => return Err(format!("Unsupported review column type: {other:?}").into()),
    })
}

#[cfg(test)]
mod tests {
    use super::super::*;

    async fn fixture() -> (tempfile::TempDir, Store, MemoryRecord) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store = tokio::task::spawn_blocking(move || Store::new(&path).unwrap())
            .await
            .unwrap();
        let record = MemoryRecord {
            id: "review-target".into(),
            app_name: "Notes".into(),
            window_title: "O'Brien's plan".into(),
            clean_text: "The plan keeps the existing parser and its regression tests.".into(),
            display_summary: "Parser regression plan".into(),
            commands: vec!["cargo test 'parser'".into()],
            enrichment_status: "pending".into(),
            ..Default::default()
        };
        store.add_batch_preserving_ids(&[record]).await.unwrap();
        let before = store
            .get_memory_by_id("review-target")
            .await
            .unwrap()
            .unwrap();
        (dir, store, before)
    }

    #[tokio::test]
    async fn deleted_source_is_not_resurrected_by_review_or_failure() {
        let (_dir, store, before) = fixture().await;
        store.delete_memory_by_id(&before.id).await.unwrap();
        let mut after = before.clone();
        after.display_summary = "New reviewed description".into();
        assert!(!store
            .replace_review_if_unchanged(&before, &after)
            .await
            .unwrap());
        after.enrichment_status = "review_failed".into();
        assert!(!store
            .replace_review_if_unchanged(&before, &after)
            .await
            .unwrap());
        assert!(store.get_memory_by_id(&before.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn edited_source_wins_over_stale_review() {
        let (_dir, store, before) = fixture().await;
        let mut newer = before.clone();
        newer.clean_text = "New source says the parser plan was cancelled.".into();
        store
            .replace_memory_preserving_chunks(&newer)
            .await
            .unwrap();
        let mut stale = before.clone();
        stale.display_summary = "Approved parser plan".into();
        assert!(!store
            .replace_review_if_unchanged(&before, &stale)
            .await
            .unwrap());
        assert_eq!(
            store
                .get_memory_by_id(&before.id)
                .await
                .unwrap()
                .unwrap()
                .clean_text,
            newer.clean_text
        );
    }

    #[tokio::test]
    async fn competing_reviewers_have_one_winner_and_preserve_nullable_inputs() {
        let (_dir, store, before) = fixture().await;
        let mut first = before.clone();
        first.display_summary = "O'Brien kept the parser tests".into();
        first.reviewer_generation += 1;
        first.commands.clear();
        let mut second = first.clone();
        second.display_summary = "Another reviewer output".into();
        assert!(store
            .replace_review_if_unchanged(&before, &first)
            .await
            .unwrap());
        assert!(!store
            .replace_review_if_unchanged(&before, &second)
            .await
            .unwrap());
        let written = store.get_memory_by_id(&before.id).await.unwrap().unwrap();
        assert_eq!(written.display_summary, first.display_summary);
        assert!(written.commands.is_empty());
        assert_eq!(written.url, before.url);
    }
}
