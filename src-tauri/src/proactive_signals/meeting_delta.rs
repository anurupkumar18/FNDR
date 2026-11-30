//! Conservative source observations for a meeting's dated context.

use crate::inference::extraction_evidence::source_evidence_sets_from_raw;
use crate::storage::MemoryRecord;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceCategory {
    Recorded,
    Pending,
    Complete,
    CapturedText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedObservation {
    pub quote: String,
    pub category: SourceCategory,
    pub source_sha256: String,
    pub line: u32,
}

fn words(text: &str) -> HashSet<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| {
            word.chars().count() >= 4
                && !matches!(
                    word.as_str(),
                    "meeting"
                        | "weekly"
                        | "daily"
                        | "review"
                        | "sync"
                        | "call"
                        | "team"
                        | "project"
                        | "planning"
                        | "discussion"
                        | "update"
                        | "status"
                        | "with"
                        | "from"
                        | "about"
                        | "this"
                        | "that"
                        | "work"
                        | "next"
                )
        })
        .collect()
}

fn category(quote: &str) -> SourceCategory {
    let context = quote.to_ascii_lowercase();
    if [
        "example",
        "proposal:",
        "please ",
        "do not ",
        "not yet",
        "```",
    ]
    .iter()
    .any(|marker| context.contains(marker))
    {
        return SourceCategory::Recorded;
    }
    let mut pending = false;
    let mut complete = false;
    for line in quote.lines() {
        match line.trim().to_ascii_lowercase().as_str() {
            "status: pending" => pending = true,
            "status: complete" | "status: completed" => complete = true,
            _ => {}
        }
    }
    match (pending, complete) {
        (true, false) => SourceCategory::Pending,
        (false, true) => SourceCategory::Complete,
        _ => SourceCategory::Recorded,
    }
}

pub fn retained_text_candidate(record: &MemoryRecord, from_ms: i64, through_ms: i64) -> bool {
    if record.timestamp < from_ms
        || record.timestamp >= through_ms
        || record.timestamp <= 0
        || record.timestamp_start != record.timestamp
        || record.timestamp_end != record.timestamp
        || record.is_consolidated
        || !record.consolidated_from.is_empty()
        || !matches!(record.source_type.as_str(), "screen" | "browser")
    {
        return false;
    }
    if record.raw_evidence.trim().is_empty() {
        return true;
    }
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(&record.raw_evidence) else {
        return false;
    };
    raw.is_object()
        && raw
            .get("source_evidence")
            .is_none_or(serde_json::Value::is_null)
        && raw
            .get("source_evidence_history")
            .is_none_or(|history| history.as_array().is_some_and(Vec::is_empty))
}

/// Source history and merged parents have no statement-specific timestamps.
/// Their quotes must not be dated using the survivor's timestamp.
pub fn observations(
    record: &MemoryRecord,
    meeting: &str,
    from_ms: i64,
    through_ms: i64,
    retained_text: Option<&str>,
) -> Vec<DatedObservation> {
    if record.timestamp < from_ms
        || record.timestamp >= through_ms
        || record.timestamp <= 0
        || record.timestamp_start != record.timestamp
        || record.timestamp_end != record.timestamp
        || record.is_consolidated
        || !record.consolidated_from.is_empty()
    {
        return Vec::new();
    }
    let raw = if record.raw_evidence.trim().is_empty() {
        serde_json::json!({})
    } else {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&record.raw_evidence) else {
            return Vec::new();
        };
        if !value.is_object() {
            return Vec::new();
        }
        value
    };
    if raw
        .get("source_evidence_history")
        .is_some_and(|history| history.as_array().is_none_or(|items| !items.is_empty()))
    {
        return Vec::new();
    }
    let topic = words(meeting);
    if topic.is_empty() {
        return Vec::new();
    }
    let relevant = |quote: &str| {
        let found = words(&format!("{} {}", record.window_title, quote));
        let shared = topic.intersection(&found).count();
        if topic.len() == 1 {
            shared == 1
                && topic
                    .iter()
                    .next()
                    .is_some_and(|word| word.chars().count() >= 7)
        } else {
            shared >= 2
        }
    };
    if raw
        .get("source_evidence")
        .is_none_or(serde_json::Value::is_null)
    {
        if !matches!(record.source_type.as_str(), "screen" | "browser") {
            return Vec::new();
        }
        let Some(line) = retained_text
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && line.chars().count() <= 280 && relevant(line))
        else {
            return Vec::new();
        };
        return vec![DatedObservation {
            quote: line.to_string(),
            category: SourceCategory::CapturedText,
            source_sha256: String::new(),
            line: 0,
        }];
    }
    if !raw["source_evidence"].is_object() {
        return Vec::new();
    }
    let current = serde_json::json!({"source_evidence": raw["source_evidence"]}).to_string();
    let mut result = Vec::new();
    for evidence in source_evidence_sets_from_raw(&current) {
        for statement in evidence.statements {
            if relevant(&statement.quote) && result.len() < 6 {
                result.push(DatedObservation {
                    category: category(&statement.quote),
                    quote: statement.quote,
                    source_sha256: evidence.source_sha256.clone(),
                    line: statement.line,
                });
            }
        }
    }
    result
}

/// Retained source from merged/history records is context, never a dated event.
pub fn undated_observation(record: &MemoryRecord, meeting: &str) -> Option<DatedObservation> {
    let raw: serde_json::Value = serde_json::from_str(&record.raw_evidence).ok()?;
    let history = raw.get("source_evidence_history");
    let has_history = history
        .and_then(serde_json::Value::as_array)
        .is_some_and(|items| !items.is_empty());
    if !record.is_consolidated
        && record.consolidated_from.is_empty()
        && record.timestamp_start == record.timestamp_end
        && !has_history
    {
        return None;
    }
    if let Some(history) = history {
        if history.as_array()?.len() > 3 {
            return None;
        }
    }
    let current = raw
        .get("source_evidence")
        .filter(|value| !value.is_null())?;
    let current = serde_json::json!({"source_evidence": current}).to_string();
    let sources = source_evidence_sets_from_raw(&current);
    if sources.len() != 1 {
        return None;
    }
    let topic = words(meeting);
    if topic.is_empty() {
        return None;
    }
    for evidence in sources {
        for statement in evidence.statements {
            let found = words(&statement.quote);
            let shared = topic.intersection(&found).count();
            let relevant = if topic.len() == 1 {
                shared == 1
                    && topic
                        .iter()
                        .next()
                        .is_some_and(|word| word.chars().count() >= 7)
            } else {
                shared >= 2
            };
            if relevant {
                return Some(DatedObservation {
                    quote: statement.quote,
                    category: SourceCategory::Recorded,
                    source_sha256: evidence.source_sha256,
                    line: statement.line,
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source(title: &str, quote: &str, at: i64) -> MemoryRecord {
        MemoryRecord { id: "one".into(), timestamp: at, timestamp_start: at, timestamp_end: at,
            window_title: title.into(), raw_evidence: json!({"source_evidence": {"version": 1, "source_sha256": "a".repeat(64), "issues": [], "statements": [{"kind": "observation", "line": 1, "quote": quote}]}}).to_string(), ..Default::default() }
    }

    #[test]
    fn dated_observations_require_topic_and_explicit_status() {
        let title = "Authentication migration review";
        let cases = [
            (
                "Authentication migration",
                "Status: pending",
                150,
                Some(SourceCategory::Pending),
            ),
            (
                "Authentication migration",
                "Status: complete",
                180,
                Some(SourceCategory::Complete),
            ),
            (
                "Authentication migration",
                "Proposal: mark this complete",
                160,
                Some(SourceCategory::Recorded),
            ),
            (
                "Authentication migration",
                "Please mark this done",
                160,
                Some(SourceCategory::Recorded),
            ),
            ("Billing migration", "Status: complete", 160, None),
            ("Authentication migration", "Status: complete", 99, None),
        ];
        for (window, quote, at, expected) in cases {
            let actual = observations(&source(window, quote, at), title, 100, 200, None);
            assert_eq!(
                actual.first().map(|value| value.category),
                expected,
                "{window} {quote}"
            );
        }
    }

    #[test]
    fn frozen_delta_replay_reports_answerability_and_relevance() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/meeting_delta_replay.json"
        ))
        .unwrap();
        let (
            mut positive,
            mut surfaced,
            mut irrelevant,
            mut unrelated_surfaced,
            mut attributed_status,
        ) = (0, 0, 0, 0, 0);
        for case in cases {
            let title = case["title"].as_str().unwrap();
            let quote = case["quote"].as_str().unwrap();
            let expected = case["expected"].as_str().unwrap();
            let mut record = source(
                case["source"].as_str().unwrap(),
                quote,
                case["at"].as_i64().unwrap(),
            );
            if case["legacy"].as_bool().unwrap() {
                record.source_type = "screen".into();
                record.raw_evidence = "{}".into();
                record.clean_text = quote.into();
            }
            let result = observations(
                &record,
                title,
                100,
                200,
                case["legacy"].as_bool().unwrap().then_some(quote),
            );
            if expected == "none" {
                irrelevant += 1;
                unrelated_surfaced += usize::from(!result.is_empty());
            } else {
                positive += 1;
                surfaced += usize::from(!result.is_empty());
            }
            if expected == "pending" || expected == "complete" {
                attributed_status +=
                    usize::from(result.first().is_some_and(|item| {
                        serde_json::to_value(item.category).unwrap() == expected
                    }));
            }
            let actual = result
                .first()
                .map(|item| {
                    serde_json::to_value(item.category)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_string()
                })
                .unwrap_or_else(|| "none".into());
            assert_eq!(actual, expected, "{}", case["id"]);
        }
        println!("meeting synthetic replay: positive sources surfaced {surfaced}/{positive}; unrelated surfaced {unrelated_surfaced}/{irrelevant}; attributed explicit statuses {attributed_status}/2");
    }

    #[test]
    fn status_labels_preserve_surrounding_lines_and_ambiguous_quotes() {
        let quote = "Authentication migration\nStatus: pending\nReview the rollout";
        let item = observations(
            &source("Authentication migration", quote, 150),
            "Authentication migration",
            100,
            200,
            None,
        );
        assert_eq!(item[0].category, SourceCategory::Pending);
        assert_eq!(item[0].quote, quote);
        let mixed = "Status: pending\nStatus: complete";
        assert_eq!(category(mixed), SourceCategory::Recorded);
        assert_eq!(
            category("Example:\nStatus: complete"),
            SourceCategory::Recorded
        );
        assert_eq!(
            category("Proposal: mark done\nStatus: complete"),
            SourceCategory::Recorded
        );
    }

    #[test]
    fn legacy_screen_text_is_neutral_and_never_promoted_to_status() {
        let mut record = source("Authentication migration", "Status: complete", 150);
        record.source_type = "screen".into();
        record.raw_evidence.clear();
        record.clean_text = "Status: complete".into();
        let result = observations(
            &record,
            "Authentication migration",
            100,
            200,
            Some("Status: complete"),
        );
        assert_eq!(result[0].category, SourceCategory::CapturedText);
        assert_eq!(result[0].quote, "Status: complete");
        let long = format!("Authentication migration {} not complete", "x".repeat(300));
        assert!(
            observations(&record, "Authentication migration", 100, 200, Some(&long)).is_empty()
        );
        record.raw_evidence = "{broken source_evidence".into();
        assert!(observations(&record, "Authentication migration", 100, 200, None).is_empty());
    }

    #[test]
    fn merged_context_requires_relevant_quote_and_stays_neutral() {
        let mut record = source(
            "Authentication migration",
            "Authentication migration\nStatus: complete\nDo not deploy yet",
            150,
        );
        record.consolidated_from.push("older".into());
        let item = undated_observation(&record, "Authentication migration review").unwrap();
        assert_eq!(item.category, SourceCategory::Recorded);
        assert_eq!(
            item.quote,
            "Authentication migration\nStatus: complete\nDo not deploy yet"
        );
        let mut raw: serde_json::Value = serde_json::from_str(&record.raw_evidence).unwrap();
        raw["source_evidence"]["statements"][0]["quote"] = json!("Billing payment completed");
        record.raw_evidence = raw.to_string();
        assert!(undated_observation(&record, "Authentication migration review").is_none());
        let mut other_source = raw["source_evidence"].clone();
        other_source["source_sha256"] = json!("b".repeat(64));
        other_source["statements"] =
            json!([{"kind":"observation","line":1,"quote":"Authentication migration"}]);
        raw["source_evidence_history"] = json!([other_source]);
        record.raw_evidence = raw.to_string();
        assert!(undated_observation(&record, "Authentication migration review").is_none());
        raw["source_evidence"]["statements"] = json!([]);
        let mut old = raw["source_evidence"].clone();
        old["statements"] =
            json!([{"kind":"observation","line":1,"quote":"Authentication migration"}]);
        raw["source_evidence_history"] = json!([old]);
        record.raw_evidence = raw.to_string();
        assert!(undated_observation(&record, "Authentication migration review").is_none());
        raw["source_evidence"]["version"] = json!(99);
        record.raw_evidence = raw.to_string();
        assert!(undated_observation(&record, "Authentication migration review").is_none());
    }

    #[test]
    fn merged_and_undated_history_cannot_be_assigned_to_window() {
        let mut record = source("Authentication migration", "Status: complete", 150);
        record.consolidated_from.push("earlier".into());
        assert!(observations(&record, "Authentication migration", 100, 200, None).is_empty());
        record.consolidated_from.clear();
        let mut raw: serde_json::Value = serde_json::from_str(&record.raw_evidence).unwrap();
        raw["source_evidence_history"] = json!([raw["source_evidence"].clone()]);
        record.raw_evidence = raw.to_string();
        assert!(observations(&record, "Authentication migration", 100, 200, None).is_empty());
    }
}
