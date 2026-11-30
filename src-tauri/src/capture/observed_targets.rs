//! Native target observations and bounded merge preservation.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Component, Path};

const MAX_TARGETS: usize = 32;
const MAX_TARGET_BYTES: usize = 128 * 1024;
const MAX_REVIEWS: usize = 32;
const MAX_REVIEW_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObservedTarget {
    pub version: u8,
    pub observation_id: String,
    pub observed_at_ms: i64,
    pub acquisition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_snapshot_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnavailableTarget {
    pub version: u8,
    pub observation_id: String,
    pub observed_at_ms: i64,
    pub acquisition: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub kind: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_path: Option<String>,
}

fn valid_observation(item: &ObservedTarget) -> bool {
    if item.version != 1
        || uuid::Uuid::parse_str(&item.observation_id).is_err()
        || item.observed_at_ms <= 0
        || item.target.value.is_empty()
        || item.target.value.len() > 4096
        || item.target.value.chars().any(char::is_control)
        || item
            .source_snapshot_id
            .as_ref()
            .is_some_and(|hash| hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return false;
    }
    match (item.acquisition.as_str(), item.target.kind.as_str()) {
        ("ax_document", "file_path") => {
            let valid_path = |value: &str| {
                let path = Path::new(value);
                value.len() <= 4096
                    && !value.chars().any(char::is_control)
                    && path.is_absolute()
                    && !path
                        .components()
                        .any(|part| matches!(part, Component::ParentDir))
            };
            valid_path(&item.target.value)
                && item.target.policy_path.as_deref().is_none_or(valid_path)
        }
        ("browser_native_url", "url") => url::Url::parse(&item.target.value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && item.target.policy_path.is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && super::strip_url_credentials(&item.target.value) == item.target.value
        }),
        _ => false,
    }
}

pub(crate) fn native_target(
    id: &str,
    observed_at_ms: i64,
    document_path: Option<&str>,
    browser_url: Option<&str>,
    source_snapshot_id: Option<&str>,
) -> Result<Vec<ObservedTarget>, String> {
    if document_path.is_some() && browser_url.is_some() {
        return Err("Ambiguous native target.".into());
    }
    let target = match (document_path, browser_url) {
        (Some(value), None) => Some(("ax_document", "file_path", value)),
        (None, Some(value)) => Some(("browser_native_url", "url", value)),
        _ => None,
    };
    let Some((acquisition, kind, value)) = target else {
        return Ok(Vec::new());
    };
    let item = ObservedTarget {
        version: 1,
        observation_id: id.into(),
        observed_at_ms,
        acquisition: acquisition.into(),
        app_name: None,
        bundle_id: None,
        target: Target {
            kind: kind.into(),
            value: value.into(),
            policy_path: None,
        },
        source_snapshot_id: source_snapshot_id.map(str::to_owned),
    };
    if !valid_observation(&item) {
        return Err("Invalid native target observation.".into());
    }
    Ok(vec![item])
}

/// Capture only application-exposed targets. Path resolution is bounded and
/// failure records no path; this does not bind the target to screenshot bytes.
pub(crate) async fn acquire_native_targets(
    observed_at_ms: i64,
    app_name: &str,
    bundle_id: Option<&str>,
    document_path: Option<&str>,
    browser_url: Option<&str>,
    blocklist: &[String],
) -> Result<(Vec<ObservedTarget>, Vec<UnavailableTarget>), String> {
    if app_name.trim().is_empty()
        || crate::privacy::Blocklist::is_internal_app(app_name, bundle_id)
        || crate::privacy::Blocklist::is_blocked(app_name, blocklist)
    {
        return Err("Capture app is not permitted.".into());
    }
    let mut targets = Vec::new();
    let mut unavailable = Vec::new();
    for (document, browser) in [(document_path, None), (None, browser_url)] {
        if document.is_none() && browser.is_none() {
            continue;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut item = native_target(&id, observed_at_ms, document, browser, None)?.remove(0);
        item.app_name = Some(app_name.to_owned());
        item.bundle_id = bundle_id.map(str::to_owned);
        if let Some(path) = document {
            if crate::privacy::Blocklist::is_context_blocked(Some(path), None, blocklist) {
                return Err("Capture target is not permitted.".into());
            }
            static RESOLUTION: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
                std::sync::OnceLock::new();
            let permit = RESOLUTION
                .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(1)))
                .clone()
                .try_acquire_owned();
            let resolved = if let Ok(permit) = permit {
                let path = path.to_owned();
                let task = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    std::fs::canonicalize(path)
                        .ok()
                        .and_then(|p| p.to_str().map(str::to_owned))
                });
                tokio::time::timeout(std::time::Duration::from_millis(100), task)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
            } else {
                None
            };
            let Some(resolved) = resolved else {
                unavailable.push(unavailable_target(&id, observed_at_ms)?);
                continue;
            };
            item.target.policy_path = Some(resolved);
        }
        if !valid_observation(&item) || !observation_permitted(&item, blocklist) {
            return Err("Capture target is not permitted.".into());
        }
        targets.push(item);
    }
    Ok((targets, unavailable))
}

fn parse_raw(raw: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(raw) {
        Ok(value) if value.is_object() => Ok(value),
        _ if !raw.contains("observed_targets")
            && !raw.contains("review_history")
            && !raw.contains("observed_target_unavailable") =>
        {
            Ok(json!({}))
        }
        _ => Err("Malformed retained history.".into()),
    }
}

pub(crate) fn read_observations(raw: &str) -> Result<Vec<ObservedTarget>, String> {
    let value = parse_raw(raw)?;
    let Some(raw_targets) = value.get("observed_targets") else {
        return Ok(Vec::new());
    };
    let targets: Vec<ObservedTarget> =
        serde_json::from_value(raw_targets.clone()).map_err(|_| "Invalid target observations.")?;
    if targets.len() > MAX_TARGETS
        || serde_json::to_vec(&targets)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_TARGET_BYTES
        || targets.iter().any(|item| !valid_observation(item))
    {
        return Err("Invalid target observations.".into());
    }
    let mut unique = std::collections::HashSet::new();
    if targets
        .iter()
        .any(|item| !unique.insert(&item.observation_id))
    {
        return Err("Duplicate target observation identity.".into());
    }
    Ok(targets)
}

pub(crate) fn unavailable_target(
    id: &str,
    observed_at_ms: i64,
) -> Result<UnavailableTarget, String> {
    let item = UnavailableTarget {
        version: 1,
        observation_id: id.into(),
        observed_at_ms,
        acquisition: "ax_document".into(),
        reason: "policy_path_unavailable".into(),
    };
    if uuid::Uuid::parse_str(id).is_err() || observed_at_ms <= 0 {
        return Err("Invalid unavailable target observation.".into());
    }
    Ok(item)
}

pub(crate) fn read_unavailable(raw: &str) -> Result<Vec<UnavailableTarget>, String> {
    let value = parse_raw(raw)?;
    let Some(entries) = value.get("observed_target_unavailable") else {
        return Ok(Vec::new());
    };
    let entries: Vec<UnavailableTarget> = serde_json::from_value(entries.clone())
        .map_err(|_| "Invalid unavailable target observations.")?;
    let mut ids = std::collections::HashSet::new();
    if entries.len() > MAX_TARGETS
        || serde_json::to_vec(&entries)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_TARGET_BYTES
        || entries.iter().any(|item| {
            item.version != 1
                || uuid::Uuid::parse_str(&item.observation_id).is_err()
                || item.observed_at_ms <= 0
                || item.acquisition != "ax_document"
                || item.reason != "policy_path_unavailable"
                || !ids.insert(&item.observation_id)
        })
    {
        return Err("Invalid unavailable target observations.".into());
    }
    Ok(entries)
}

pub(crate) fn observation_permitted(observation: &ObservedTarget, blocklist: &[String]) -> bool {
    observation.app_name.as_deref().is_some_and(|name| {
        !name.trim().is_empty()
            && name.len() <= 4096
            && !name.chars().any(char::is_control)
            && !crate::privacy::Blocklist::is_internal_app(name, observation.bundle_id.as_deref())
            && !crate::privacy::Blocklist::is_blocked(name, blocklist)
            && target_permitted(&observation.target, blocklist)
    })
}

pub(crate) fn target_permitted(target: &Target, blocklist: &[String]) -> bool {
    if target.kind == "file_path" && target.policy_path.is_none() {
        return false;
    }
    !crate::privacy::Blocklist::is_context_blocked(Some(&target.value), None, blocklist)
        && target.policy_path.as_deref().is_none_or(|path| {
            !crate::privacy::Blocklist::is_context_blocked(Some(path), None, blocklist)
        })
}

pub(crate) fn targets_permitted(raw: &str, blocklist: &[String]) -> bool {
    read_unavailable(raw).is_ok()
        && read_observations(raw).is_ok_and(|targets| {
            targets
                .iter()
                .all(|observation| observation_permitted(observation, blocklist))
        })
}

pub(crate) fn merge_histories(existing: &str, incoming: &str) -> Result<Value, String> {
    let mut targets = read_observations(existing)?;
    for target in read_observations(incoming)? {
        if let Some(previous) = targets
            .iter()
            .find(|item| item.observation_id == target.observation_id)
        {
            if previous != &target {
                return Err("Conflicting target observation identity.".into());
            }
        } else {
            targets.push(target);
        }
    }
    if targets.len() > MAX_TARGETS
        || serde_json::to_vec(&targets)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_TARGET_BYTES
    {
        return Err("Target history full.".into());
    }
    let mut unavailable = read_unavailable(existing)?;
    for item in read_unavailable(incoming)? {
        if let Some(previous) = unavailable
            .iter()
            .find(|prior| prior.observation_id == item.observation_id)
        {
            if previous != &item {
                return Err("Conflicting unavailable observation identity.".into());
            }
        } else {
            unavailable.push(item);
        }
    }
    if unavailable.len() > MAX_TARGETS
        || serde_json::to_vec(&unavailable)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_TARGET_BYTES
        || unavailable.iter().any(|item| {
            targets
                .iter()
                .any(|target| target.observation_id == item.observation_id)
        })
    {
        return Err("Unavailable target history full or conflicting.".into());
    }
    let mut reviews = Vec::<Value>::new();
    for raw in [existing, incoming] {
        let value = parse_raw(raw)?;
        if let Some(history) = value.get("review_history") {
            let entries = history.as_array().ok_or("Invalid review history.")?;
            for entry in entries {
                if !reviews.contains(entry) {
                    reviews.push(entry.clone());
                }
            }
        }
    }
    if reviews.len() > MAX_REVIEWS
        || serde_json::to_vec(&reviews)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_REVIEW_BYTES
    {
        return Err("Review history full.".into());
    }
    Ok(
        json!({"observed_targets": targets, "observed_target_unavailable": unavailable, "review_history": reviews}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u128) -> String {
        uuid::Uuid::from_u128(n).to_string()
    }

    #[test]
    fn native_targets_are_typed_and_never_invented_from_other_fields() {
        let captured = native_target(&id(1), 100, Some("/tmp/paper.pdf"), None, None).unwrap();
        assert_eq!(captured[0].acquisition, "ax_document");
        assert_eq!(captured[0].target.kind, "file_path");
        assert!(native_target(&id(2), 100, None, None, None)
            .unwrap()
            .is_empty());
        assert!(native_target(&id(3), 100, Some("relative/guessed.pdf"), None, None).is_err());
        assert!(native_target(
            &id(4),
            100,
            None,
            Some("https://name:secret@example.test/a"),
            None
        )
        .is_err());
    }

    #[test]
    fn target_privacy_uses_current_blocklist_and_malformed_metadata_fails_closed() {
        let mut observations = native_target(
            &id(1),
            100,
            Some("/tmp/private-project/paper.pdf"),
            None,
            None,
        )
        .unwrap();
        assert!(!targets_permitted(
            &json!({"observed_targets": observations}).to_string(),
            &[]
        ));
        observations[0].app_name = Some("Editor".into());
        observations[0].target.policy_path = Some("/tmp/private-project/paper.pdf".into());
        let raw = json!({"observed_targets": observations}).to_string();
        assert!(targets_permitted(&raw, &[]));
        assert!(!targets_permitted(&raw, &["private-project".into()]));
        let mut alias = native_target(&id(2), 100, Some("/tmp/alias.pdf"), None, None).unwrap();
        alias[0].app_name = Some("Editor".into());
        alias[0].target.policy_path = Some("/tmp/private-project/paper.pdf".into());
        assert!(!targets_permitted(
            &json!({"observed_targets": alias}).to_string(),
            &["private-project".into()]
        ));
        assert!(!targets_permitted(r#"{"observed_targets": [42]}"#, &[]));
        assert!(targets_permitted("legacy unreadable evidence", &[]));
    }

    #[test]
    fn merge_keeps_distinct_original_observations_and_review_history() {
        let first = native_target(&id(1), 100, Some("/tmp/paper.pdf"), None, None).unwrap();
        let second = native_target(&id(2), 200, Some("/tmp/paper.pdf"), None, None).unwrap();
        let a = json!({"observed_targets": first, "review_history": [{"at_ms": 1, "previous": {"memory_context":"old"}}], "review_work": {"state":"running"}}).to_string();
        let b = json!({"observed_targets": second, "review_history": [{"at_ms": 2, "previous": {"memory_context":"new"}}]}).to_string();
        let merged = merge_histories(&a, &b).unwrap();
        assert_eq!(merged["observed_targets"].as_array().unwrap().len(), 2);
        assert_eq!(merged["observed_targets"][0]["observed_at_ms"], 100);
        assert_eq!(merged["observed_targets"][1]["observed_at_ms"], 200);
        assert_eq!(merged["review_history"].as_array().unwrap().len(), 2);
        assert!(merged.get("review_work").is_none());
    }

    #[tokio::test]
    async fn acquisition_records_original_app_and_does_not_link_unresolved_paths() {
        let (targets, unavailable) = acquire_native_targets(
            300,
            "Browser",
            Some("example.browser"),
            Some("/definitely-unavailable-fndr-test/file.pdf"),
            Some("https://example.test/page"),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].app_name.as_deref(), Some("Browser"));
        assert_eq!(targets[0].observed_at_ms, 300);
        assert!(targets[0].source_snapshot_id.is_none());
        assert_eq!(unavailable.len(), 1);
        assert!(!serde_json::to_string(&unavailable)
            .unwrap()
            .contains("file.pdf"));
        assert!(acquire_native_targets(
            300,
            "Browser",
            None,
            None,
            Some("https://example.test/page"),
            &["example.test".into()]
        )
        .await
        .is_err());
    }

    #[test]
    fn original_app_not_survivor_app_controls_visibility() {
        let mut observation = native_target(&id(10), 100, None, Some("https://example.test"), None)
            .unwrap()
            .remove(0);
        assert!(!observation_permitted(&observation, &[]));
        observation.app_name = Some("Private Editor".into());
        assert!(!observation_permitted(
            &observation,
            &["Private Editor".into()]
        ));
        assert!(observation_permitted(&observation, &[]));
    }

    #[test]
    fn unavailable_observations_are_bounded_path_free_and_survive_merge() {
        let unavailable = unavailable_target(&id(9), 300).unwrap();
        let merged = merge_histories(
            "{}",
            &json!({"observed_target_unavailable": [unavailable]}).to_string(),
        )
        .unwrap();
        assert_eq!(
            merged["observed_target_unavailable"][0]["observation_id"],
            id(9)
        );
        assert!(!merged.to_string().contains("/tmp/"));
        let oversized = (1..=33)
            .map(|n| unavailable_target(&id(n), n as i64).unwrap())
            .collect::<Vec<_>>();
        assert!(merge_histories(
            "{}",
            &json!({"observed_target_unavailable": oversized}).to_string()
        )
        .is_err());
    }

    #[test]
    fn conflicting_ids_unknown_versions_and_overflow_refuse_consolidation() {
        let first = native_target(&id(1), 100, Some("/tmp/a.pdf"), None, None).unwrap();
        let other = native_target(&id(1), 200, Some("/tmp/b.pdf"), None, None).unwrap();
        assert!(merge_histories(
            &json!({"observed_targets":first}).to_string(),
            &json!({"observed_targets":other}).to_string()
        )
        .is_err());
        assert!(merge_histories(
            "{}",
            &json!({"observed_targets":[{"version":99}]}).to_string()
        )
        .is_err());
        let too_many = (0..33)
            .map(|n| json!({"at_ms":n,"previous":{"memory_context":"old"}}))
            .collect::<Vec<_>>();
        assert!(merge_histories("{}", &json!({"review_history":too_many}).to_string()).is_err());
    }
}
