//! Attributed observations for questions where inferred status would mislead.

use crate::context_runtime::context_pack::{EvidencePack, SourceStatementRef};
use crate::search::MemoryCard;
use crate::storage::MemoryRecord;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Observation {
    pub label: &'static str,
    pub quote: String,
    pub memory_ids: Vec<String>,
    pub source_sha256: String,
    pub line: u32,
}

pub fn needs_observations(question: &str, retrieval_query: &str) -> bool {
    let words = retrieval_query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    question
        .trim()
        .trim_end_matches('?')
        .eq_ignore_ascii_case("why")
        || words.iter().any(|word| {
            matches!(
                word.as_str(),
                "why"
                    | "who"
                    | "when"
                    | "decision"
                    | "decide"
                    | "decided"
                    | "proposal"
                    | "proposed"
                    | "pending"
                    | "completed"
                    | "complete"
                    | "done"
                    | "deadline"
                    | "owner"
                    | "status"
                    | "finished"
                    | "due"
                    | "responsible"
                    | "approved"
                    | "shipped"
                    | "released"
                    | "resolved"
            )
        })
}

fn has_reason(quote: &str) -> bool {
    quote.lines().any(|line| {
        line.trim_start()
            .to_ascii_lowercase()
            .starts_with("reason:")
    })
}

fn label(quote: &str) -> &'static str {
    let lower = quote.trim_start().to_ascii_lowercase();
    if lower.starts_with("proposal:") {
        "Source label: Proposal"
    } else if lower.starts_with("decision:") {
        "Source label: Decision"
    } else if lower == "status: pending" {
        "Source label: pending"
    } else if lower == "status: complete" {
        "Source label: complete"
    } else {
        "Source recorded"
    }
}

pub fn observations(
    evidence: &EvidencePack,
    cards: &[MemoryCard],
    records: &HashMap<String, MemoryRecord>,
    topic: &str,
    question: &str,
    blocklist: &[String],
) -> Vec<Observation> {
    let terms = topic
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|word| {
            word.len() >= 4
                && !matches!(
                    word.as_str(),
                    "what"
                        | "when"
                        | "where"
                        | "which"
                        | "about"
                        | "decision"
                        | "decided"
                        | "status"
                        | "pending"
                        | "complete"
                        | "proposal"
                        | "implementation"
                )
        })
        .collect::<Vec<_>>();
    let ids = cards
        .iter()
        .filter(|card| {
            records.get(&card.id).is_some_and(|record| {
                let text =
                    format!("{} {}", record.window_title, record.clean_text).to_ascii_lowercase();
                terms.iter().any(|term| text.contains(term))
            })
        })
        .map(|card| card.id.clone())
        .collect::<Vec<_>>();
    let mut current = EvidencePack::default();
    for statement in &evidence.source_statements {
        let memory_ids = statement
            .memory_ids
            .iter()
            .filter(|id| {
                ids.contains(id)
                    && records.get(*id).is_some_and(|record| {
                        crate::context_runtime::evidence_pack::source_statements_for_record(
                            record, blocklist,
                        )
                        .iter()
                        .any(|candidate| {
                            candidate.source_sha256 == statement.source_sha256
                                && candidate.line == statement.line
                                && candidate.kind == statement.kind
                                && candidate.quote == statement.quote
                        })
                    })
            })
            .cloned()
            .collect::<Vec<_>>();
        if !memory_ids.is_empty() {
            let mut checked = statement.clone();
            checked.memory_ids = memory_ids;
            current.source_statements.push(checked);
        }
    }
    select_statements(
        &current,
        &ids,
        question.trim().to_ascii_lowercase().starts_with("why"),
    )
}

fn select_statements(
    evidence: &EvidencePack,
    relevant_ids: &[String],
    why: bool,
) -> Vec<Observation> {
    let mut candidates = evidence
        .source_statements
        .iter()
        .filter_map(|statement: &SourceStatementRef| {
            let ids = statement
                .memory_ids
                .iter()
                .filter(|id| relevant_ids.contains(id))
                .cloned()
                .collect::<Vec<_>>();
            if ids.is_empty() || statement.quote.trim().is_empty() {
                return None;
            }
            Some(Observation {
                label: label(&statement.quote),
                quote: statement.quote.clone(),
                memory_ids: ids,
                source_sha256: statement.source_sha256.clone(),
                line: statement.line,
            })
        })
        .collect::<Vec<_>>();
    if why {
        candidates.sort_by_key(|item| !has_reason(&item.quote));
    }
    candidates.truncate(3);
    candidates
}

pub fn message(question: &str, observations: &[Observation]) -> &'static str {
    if question.trim().to_ascii_lowercase().starts_with("why") {
        if observations.iter().any(|item| has_reason(&item.quote)) {
            "A source contains a reason-labelled statement. Check its context."
        } else {
            "I did not find an explicit reason in the selected observations."
        }
    } else if observations.is_empty() {
        "I did not find a directly recorded statement among the selected observations. Related sources are shown below."
    } else {
        "These are observations from the retrieved sources."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_labels_require_explicit_anchors_and_preserve_negation() {
        assert_eq!(label("Proposal: release Friday"), "Source label: Proposal");
        assert_eq!(
            label("Decision: do not release Friday"),
            "Source label: Decision"
        );
        assert_eq!(label("Status: pending"), "Source label: pending");
        assert_eq!(label("Status: complete"), "Source label: complete");
        assert_eq!(label("Please mark it done"), "Source recorded");
        assert_eq!(
            label("We proposed calling this complete"),
            "Source recorded"
        );
    }
    #[test]
    fn unsupported_reason_is_not_inferred_from_an_observation() {
        let item = Observation {
            label: "Source recorded",
            quote: "The setting was changed.".into(),
            memory_ids: vec!["a".into()],
            source_sha256: "a".repeat(64),
            line: 1,
        };
        assert!(message("Why?", &[item]).contains("did not find an explicit reason"));
    }
    #[test]
    fn reason_is_prioritized_and_unrelated_source_is_excluded() {
        let statement = |id: &str, quote: &str, line| SourceStatementRef {
            memory_ids: vec![id.into()],
            kind: "observation".into(),
            quote: quote.into(),
            source_sha256: "a".repeat(64),
            line,
        };
        let evidence = EvidencePack {
            source_statements: vec![
                statement("auth", "first", 1),
                statement("auth", "second", 2),
                statement("auth", "third", 3),
                statement("auth", "Reason: reject expired tokens.", 4),
                statement("billing", "Reason: send invoices.", 5),
            ],
            ..Default::default()
        };
        let selected = select_statements(&evidence, &["auth".into()], true);
        assert_eq!(selected.len(), 3);
        assert_eq!(selected[0].line, 4);
        assert!(selected.iter().all(|item| item.memory_ids == ["auth"]));
    }
    #[test]
    fn changed_source_omits_stale_observation() {
        let mut record = MemoryRecord {
            id: "auth".into(),
            app_name: "Editor".into(),
            window_title: "authentication".into(),
            clean_text: "authentication notes".into(),
            ..Default::default()
        };
        let raw = |quote: &str| {
            serde_json::json!({"source_evidence": {
                "version": 1, "source_sha256": "a".repeat(64), "issues": [],
                "statements": [{"kind":"observation", "line":1, "quote":quote}]
            }})
            .to_string()
        };
        record.raw_evidence = raw("Reason: old rule.");
        let evidence = EvidencePack {
            source_statements: crate::context_runtime::evidence_pack::source_statements_for_record(
                &record,
                &[],
            ),
            ..Default::default()
        };
        let result =
            crate::context_runtime::retrieval_routes::memory_record_to_search_result(&record, 1.0);
        let card = crate::search::memory_cards::build_fallback_card("authentication", &result);
        let mut records = HashMap::from([(record.id.clone(), record.clone())]);
        assert_eq!(
            observations(
                &evidence,
                &[card.clone()],
                &records,
                "authentication",
                "Why?",
                &[]
            )
            .len(),
            1
        );
        record.raw_evidence = raw("Reason: changed rule.");
        records.insert(record.id.clone(), record);
        assert!(
            observations(&evidence, &[card], &records, "authentication", "Why?", &[]).is_empty()
        );
    }
}
