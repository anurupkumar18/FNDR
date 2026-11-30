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
        if start_ms != i64::MIN {
            filters.push(format!("timestamp >= {start_ms}"));
        }
        if end_ms != i64::MAX {
            filters.push(format!("timestamp <= {end_ms}"));
        }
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

    /// One scanner retains its original dataset view while maintenance updates
    /// rows. Reopening offset pages after each UPDATE could skip relocated rows.
    /// Hydrate at most 64 records per yielded batch; callers retain row CAS.
    pub(crate) async fn stream_review_rows(
        &self,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<
        futures::stream::BoxStream<'static, Result<Vec<MemoryRecord>, lancedb::Error>>,
        Box<dyn std::error::Error>,
    > {
        let mut filters = vec!["is_soft_deleted = false".to_string()];
        if start_ms != i64::MIN {
            filters.push(format!("timestamp >= {start_ms}"));
        }
        if end_ms != i64::MAX {
            filters.push(format!("timestamp <= {end_ms}"));
        }
        let mut options = lancedb::query::QueryExecutionOptions::default();
        options.max_batch_length = 64;
        let rows = self
            .table
            .query()
            .only_if(filters.join(" AND "))
            .execute_with_options(options)
            .await?;
        Ok(futures::StreamExt::boxed(
            rows.map_ok(|batch| batch_to_memory_records(&batch)),
        ))
    }

    /// Capture computes outside the writer gate. A competing source edit,
    /// review or erasure rejects the merge before any child data is touched.
    /// This serializes this Store's writers, not cross-table readers/crashes.
    pub(crate) async fn replace_capture_if_unchanged(
        &self,
        before: &MemoryRecord,
        after: &MemoryRecord,
        incoming_text: &str,
        may_publish: impl Fn() -> bool,
        admit_verbatim: impl Fn(&MemoryRecord, &str, i64) -> Option<String>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let normalized = normalize_record_for_index(after);
        if !is_indexable_memory_record(&normalized) {
            return Ok(false);
        }
        let _write = self.write_admission.lock().await;
        if !may_publish() {
            return Ok(false);
        }
        let Some((predicate, changes)) = self
            .prepare_review_update_locked(before, &normalized)
            .await?
        else {
            return Ok(false);
        };
        let existing_text = self.verbatim_entry_unchecked(&before.id).await?;
        let retained_text = existing_text.as_ref().and_then(|entry| {
            admit_verbatim(before, &entry.text, entry.captured_at)
                .map(|text| (text, entry.captured_at))
        });
        let incoming = incoming_text.trim();
        let combined = match retained_text.as_ref() {
            Some((older, _)) if incoming.is_empty() || older.contains(incoming) => older.clone(),
            Some((older, _)) => format!("{older}\n\n{incoming}"),
            None => incoming.to_string(),
        };
        // One verbatim row cannot encode per-span ages. Keep the oldest age
        // rather than renewing old retained words each time capture merges.
        let captured_at = retained_text
            .as_ref()
            .map(|(_, at)| (*at).min(normalized.timestamp))
            .unwrap_or(normalized.timestamp);
        let next_text = admit_verbatim(&normalized, &combined, captured_at);
        if !may_publish() {
            return Ok(false);
        }
        // Remove stale derived indexes before publishing the changed parent.
        // Logical writers cannot change the compared row while admitted.
        self.delete_chunks_for_memories_locked(&[before.id.clone()])
            .await?;
        self.memories_v5_table
            .delete(&format!("id = '{}'", sql_escape(&before.id)))
            .await?;
        if !self.apply_review_update_locked(predicate, changes).await? {
            return Err("Capture merge source changed outside the admitted writer".into());
        }
        if existing_text.is_some() && retained_text.is_none() {
            self.delete_verbatim_for_memories_locked(&[before.id.clone()])
                .await?;
        }
        if let Some(text) = next_text.filter(|text| !text.trim().is_empty()) {
            self.put_verbatim_locked(&[VerbatimEntry {
                memory_id: normalized.id.clone(),
                text,
                captured_at,
            }])
            .await?;
        }
        Ok(true)
    }

    /// One Lance UPDATE checks the observed row and changes only revised columns.
    /// It has no insert branch: deletion and competing edits win over stale review.
    pub(crate) async fn replace_review_if_unchanged(
        &self,
        before: &MemoryRecord,
        after: &MemoryRecord,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let _write = self.write_admission.lock().await;
        self.replace_review_if_unchanged_locked(before, after).await
    }

    /// Caller must hold this Store's source_projection_guard.
    pub(crate) async fn replace_review_if_unchanged_admitted(
        &self,
        before: &MemoryRecord,
        after: &MemoryRecord,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        self.replace_review_if_unchanged_locked(before, after).await
    }

    async fn replace_review_if_unchanged_locked(
        &self,
        before: &MemoryRecord,
        after: &MemoryRecord,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let Some((predicate, changes)) = self.prepare_review_update_locked(before, after).await?
        else {
            return Ok(false);
        };
        self.apply_review_update_locked(predicate, changes).await
    }

    async fn prepare_review_update_locked(
        &self,
        before: &MemoryRecord,
        after: &MemoryRecord,
    ) -> Result<Option<(String, Vec<(String, String)>)>, Box<dyn std::error::Error>> {
        if before.id.is_empty() || before.id != after.id || before.is_soft_deleted {
            return Err("Invalid review memory identity".into());
        }
        let batches: Vec<RecordBatch> = self
            .table
            .query()
            .only_if(format!("id = '{}'", sql_escape(&before.id)))
            .limit(1)
            .execute()
            .await?
            .try_collect()
            .await?;
        let Some(actual) = batches.iter().find(|batch| batch.num_rows() > 0) else {
            return Ok(None);
        };
        let Some(current) = batch_to_memory_records(actual).into_iter().next() else {
            return Ok(None);
        };
        let old = records_to_batch(&[before.clone()])?;
        let observed = records_to_batch(&[current])?;
        let new = records_to_batch(&[after.clone()])?;
        let mut conditions = Vec::new();
        let mut changes = Vec::new();
        for (index, field) in old.schema().fields().iter().enumerate() {
            let name = field.name();
            // Reads may touch these while review is running. Never overwrite them.
            if matches!(name.as_str(), "last_accessed_at" | "decay_score") {
                continue;
            }
            let expected = old.column(index);
            let next = new.column(index);
            let changed = expected.to_data() != next.to_data();
            // Unchanged vectors do not affect model input and are not overwritten.
            if !changed && matches!(field.data_type(), DataType::FixedSizeList(_, _)) {
                continue;
            }
            if expected.to_data() != observed.column(index).to_data() {
                return Ok(None);
            }
            // Hydration supplies legacy fallbacks. Compare the caller's view,
            // but predicate on real stored values and write only caller changes.
            let previous = actual
                .column_by_name(name)
                .ok_or("Missing stored review column")?;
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
            return Ok(None);
        }
        Ok(Some((balanced_and(&conditions), changes)))
    }

    async fn apply_review_update_locked(
        &self,
        predicate: String,
        changes: Vec<(String, String)>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let mut update = self.table.update().only_if(predicate);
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
                .map(|i| {
                    if !values.is_null(i) && values.data_type() == &DataType::Float32 {
                        let value = values
                            .as_any()
                            .downcast_ref::<Float32Array>()
                            .unwrap()
                            .value(i);
                        if !value.is_finite() {
                            return Err("Non-finite review vector".into());
                        }
                        // Lance's array parser accepts literals, not per-item CAST.
                        // Widen exactly before formatting so comparison against an
                        // existing f32 vector remains exact after SQL coercion.
                        Ok(format!("{:?}", f64::from(value)))
                    } else {
                        value_sql(values.as_ref(), i)
                    }
                })
                .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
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
    async fn conditional_review_round_trips_nonzero_float_vectors_and_rejects_stale_ones() {
        let (_dir, store, original) = fixture().await;
        let mut first = original.clone();
        first.embedding = (0..384)
            .map(|i| (i as f32 - 191.0) * 0.0012345678)
            .collect();
        first.snippet_embedding = first.embedding.iter().rev().copied().collect();
        assert!(store
            .replace_review_if_unchanged(&original, &first)
            .await
            .unwrap());
        let before = store.get_memory_by_id(&first.id).await.unwrap().unwrap();
        assert_eq!(before.embedding, first.embedding);
        assert_eq!(before.snippet_embedding, first.snippet_embedding);
        let mut next = before.clone();
        next.embedding[23] = 0.12345679;
        next.embedding[25] = -1.2345679e-20;
        next.snippet_embedding[42] = -0.2345679;
        assert!(store
            .replace_review_if_unchanged(&before, &next)
            .await
            .unwrap());
        let after = store.get_memory_by_id(&first.id).await.unwrap().unwrap();
        assert_eq!(after.embedding, next.embedding);
        assert_eq!(after.snippet_embedding, next.snippet_embedding);
        assert!(!store
            .replace_review_if_unchanged(&before, &first)
            .await
            .unwrap());
        let raw = store
            .table
            .query()
            .only_if("id = 'review-target'")
            .execute()
            .await
            .unwrap()
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        let vector = raw[0].column_by_name("embedding").unwrap();
        assert!(
            matches!(vector.data_type(), arrow_schema::DataType::FixedSizeList(field, 384)
            if field.data_type() == &arrow_schema::DataType::Float32)
        );
        let persisted = vector
            .as_any()
            .downcast_ref::<arrow_array::FixedSizeListArray>()
            .unwrap()
            .value(0);
        assert_eq!(
            persisted
                .as_any()
                .downcast_ref::<Float32Array>()
                .unwrap()
                .values()
                .as_ref(),
            next.embedding.as_slice(),
            "stale rejection cannot change the accepted vector"
        );
    }

    #[tokio::test]
    async fn repair_stream_keeps_all_original_rows_while_updates_relocate_them() {
        let (_dir, store, before) = fixture().await;
        let records = (0..70)
            .map(|index| {
                let mut row = before.clone();
                row.id = format!("stream-{index:03}");
                row.timestamp = index + 1;
                row
            })
            .collect::<Vec<_>>();
        store.add_batch_preserving_ids(&records).await.unwrap();
        let mut rows = store.stream_review_rows(1, 70).await.unwrap();
        let mut seen = std::collections::HashSet::new();
        while let Some(batch) = rows.try_next().await.unwrap() {
            assert!(batch.len() <= 64);
            for row in batch {
                assert!(seen.insert(row.id.clone()), "original row yielded twice");
                let mut changed = row.clone();
                changed.memory_context = "Updated after scanner creation".into();
                assert!(store
                    .replace_review_if_unchanged(&row, &changed)
                    .await
                    .unwrap());
            }
        }
        assert_eq!(seen.len(), 70);
        let mut current = store.stream_review_rows(1, 70).await.unwrap();
        let mut count = 0;
        while let Some(batch) = current.try_next().await.unwrap() {
            count += batch.len();
            assert!(batch
                .iter()
                .all(|row| row.memory_context == "Updated after scanner creation"));
        }
        assert_eq!(count, 70);
    }

    #[tokio::test]
    async fn capture_merge_and_review_cannot_overwrite_each_others_history() {
        let (_dir, store, before) = fixture().await;
        let mut reviewed = before.clone();
        reviewed.raw_evidence = r#"{"review_history":[{"previous":"retained"}]}"#.into();
        let mut merged = before.clone();
        merged
            .clean_text
            .push_str(" A later observation adds a regression case.");
        let (review, capture) = tokio::join!(
            store.replace_review_if_unchanged(&before, &reviewed),
            store.replace_capture_if_unchanged(&before, &merged, "", || true, |_, _, _| None),
        );
        assert_ne!(
            review.unwrap(),
            capture.unwrap(),
            "exactly one observed-row owner wins"
        );
        let row = store.get_memory_by_id(&before.id).await.unwrap().unwrap();
        assert!(row.raw_evidence == reviewed.raw_evidence || row.clean_text == merged.clean_text);
        assert_eq!(
            store.table.count_rows(None).await.unwrap(),
            1,
            "successful merges retain card count"
        );
    }

    #[tokio::test]
    async fn capture_merge_does_not_recreate_forgotten_parent_or_swept_verbatim() {
        let (_dir, store, before) = fixture().await;
        store
            .put_verbatim(&[VerbatimEntry {
                memory_id: before.id.clone(),
                text: "expired old words".into(),
                captured_at: 1,
            }])
            .await
            .unwrap();
        store.delete_all_verbatim().await.unwrap();
        let mut merged = before.clone();
        merged.clean_text.push_str(" Fresh source observation.");
        assert!(store
            .replace_capture_if_unchanged(
                &before,
                &merged,
                "new words",
                || true,
                |_, text, _| Some(text.to_string())
            )
            .await
            .unwrap());
        assert_eq!(
            store
                .verbatim_text_unchecked(&before.id)
                .await
                .unwrap()
                .as_deref(),
            Some("new words")
        );
        let observed = store.get_memory_by_id(&before.id).await.unwrap().unwrap();
        store.delete_memory_by_id(&before.id).await.unwrap();
        assert!(!store
            .replace_capture_if_unchanged(
                &observed,
                &merged,
                "old words",
                || true,
                |_, text, _| Some(text.to_string())
            )
            .await
            .unwrap());
        assert!(store.get_memory_by_id(&before.id).await.unwrap().is_none());
        assert!(store
            .verbatim_text_unchecked(&before.id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn capture_merge_keeps_oldest_verbatim_age_and_filters_expired_carry() {
        let (_dir, store, before) = fixture().await;
        store
            .put_verbatim(&[VerbatimEntry {
                memory_id: before.id.clone(),
                text: "old words".into(),
                captured_at: 10,
            }])
            .await
            .unwrap();
        let mut merged = before.clone();
        merged.timestamp = 100;
        merged.clean_text.push_str(" Another source observation.");
        assert!(store
            .replace_capture_if_unchanged(
                &before,
                &merged,
                "new words",
                || true,
                |_, text, at| {
                    assert!(at == 10 || at == 100);
                    Some(text.to_string())
                }
            )
            .await
            .unwrap());
        let entry = store
            .verbatim_entry_unchecked(&before.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            entry.captured_at, 10,
            "merge cannot renew carried source age"
        );
        let current = store.get_memory_by_id(&before.id).await.unwrap().unwrap();
        let mut next = current.clone();
        next.timestamp = 200;
        next.clean_text.push_str(" Final source observation.");
        assert!(store
            .replace_capture_if_unchanged(
                &current,
                &next,
                "fresh words",
                || true,
                |_, text, at| (at >= 100).then(|| text.to_string())
            )
            .await
            .unwrap());
        let entry = store
            .verbatim_entry_unchecked(&before.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entry.text, "fresh words");
        assert_eq!(entry.captured_at, 200);
    }

    #[tokio::test]
    async fn capture_conflict_and_revoked_admission_leave_child_data_untouched() {
        let (_dir, store, before) = fixture().await;
        store
            .upsert_memory_chunks(&[MemoryChunkRecord {
                id: "child".into(),
                memory_id: before.id.clone(),
                chunk_index: 0,
                line_kind: "plain".into(),
                text: "Original source chunk".into(),
                embedding: vec![0.01; BGE_V5_DIMENSIONS],
                created_at: 1,
                app_name: before.app_name.clone(),
                window_title: before.window_title.clone(),
                day_bucket: String::new(),
                content_hash: "original".into(),
            }])
            .await
            .unwrap();
        let mut after = before.clone();
        after.clean_text.push_str(" New source words.");
        assert!(!store
            .replace_capture_if_unchanged(&before, &after, "", || false, |_, _, _| None)
            .await
            .unwrap());
        assert_eq!(
            store
                .list_chunks_for_memory(&before.id)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(store
            .replace_capture_if_unchanged(&before, &after, "", || true, |_, _, _| None)
            .await
            .unwrap());
        assert!(store
            .list_chunks_for_memory(&before.id)
            .await
            .unwrap()
            .is_empty());
        assert!(store.get_memory_by_id(&before.id).await.unwrap().is_some());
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
