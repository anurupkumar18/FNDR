//! Meeting prep from the calendar (ADR 029): its switch and macOS calendar
//! access. The calendar is read on this Mac only; see
//! `proactive_signals::calendar`.

use crate::context_runtime::{retrieve_search_results, RetrieveRequest};
use crate::proactive_signals::calendar::{
    brief_window, calendars_to_read, next_event, BriefWindow, CalendarSource, CalendarStatus,
    BRIEF_AHEAD_MS, BRIEF_HISTORY_MS,
};
use crate::proactive_signals::eventkit::EventKitCalendar;
use crate::proactive_signals::meeting_delta::{
    observations, retained_text_candidate, undated_observation, SourceCategory,
};
use crate::AppState;
use serde::Serialize;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::State;

const CALENDAR_PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarPrepState {
    pub enabled: bool,
    pub status: CalendarStatus,
}

/// Turning the switch on asks macOS for access (the system prompt appears
/// only the first time) and stays on only when access is granted. Turning it
/// off asks for nothing.
fn switch_calendar_prep(source: &dyn CalendarSource, requested: bool) -> CalendarPrepState {
    let status = if requested {
        source.request_access()
    } else {
        source.status()
    };
    CalendarPrepState {
        enabled: requested && status == CalendarStatus::Granted,
        status,
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn calendar_meeting_prep_state(
    state: State<'_, Arc<AppState>>,
) -> Result<CalendarPrepState, String> {
    let status = blocking(|| EventKitCalendar.status()).await?;
    Ok(CalendarPrepState {
        enabled: state
            .inner()
            .config
            .read()
            .proactive_signals
            .calendar_meeting_prep,
        status,
    })
}

#[tauri::command]
pub async fn set_calendar_meeting_prep(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<CalendarPrepState, String> {
    let next = blocking(move || switch_calendar_prep(&EventKitCalendar, enabled)).await?;
    state.update_privacy_config(|config| {
        let changed = config.proactive_signals.calendar_meeting_prep != next.enabled;
        config.proactive_signals.calendar_meeting_prep = next.enabled;
        changed
    })?;
    Ok(next)
}

const BRIEF_MEMORIES: usize = 6;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefMemory {
    pub id: String,
    pub title: String,
    pub app_name: String,
    pub timestamp: Option<i64>,
    pub snippet: String,
    pub source_category: SourceCategory,
    pub source_line: u32,
    pub source_sha256: Option<String>,
}

fn select_sources(
    dated: Vec<Vec<BriefMemory>>,
    undated: Vec<Vec<BriefMemory>>,
) -> Vec<BriefMemory> {
    let mut selected = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for groups in [dated, undated] {
        let mut groups = groups
            .into_iter()
            .map(std::collections::VecDeque::from)
            .collect::<Vec<_>>();
        while selected.len() < BRIEF_MEMORIES {
            let mut progressed = false;
            for group in &mut groups {
                if let Some(item) = group.pop_front() {
                    progressed = true;
                    let duplicate = item.source_sha256.as_ref().is_some_and(|hash| {
                        !seen.insert((hash.clone(), item.source_line, item.snippet.clone()))
                    });
                    if !duplicate {
                        selected.push(item);
                    }
                }
                if selected.len() == BRIEF_MEMORIES {
                    break;
                }
            }
            if !progressed {
                break;
            }
        }
    }
    selected
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefThread {
    pub key: String,
    pub title: String,
}

/// Why a brief is empty, or that it holds a meeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BriefState {
    /// The calendar switch is off.
    Off,
    /// The switch is on but macOS has not granted calendar access.
    NoAccess,
    /// Private Mode: nothing is read.
    Private,
    /// No meeting in the next day.
    NoMeeting,
    Ready,
}

/// The next meeting and what FNDR remembers that bears on it. The event
/// title goes only to this Mac's own search and to the window that asked.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingBrief {
    pub state: BriefState,
    pub title: Option<String>,
    pub starts_at: Option<i64>,
    pub strong_match: bool,
    pub thread: Option<BriefThread>,
    pub memories: Vec<BriefMemory>,
    pub window: Option<BriefWindow>,
    pub observations_are_heuristic: bool,
    pub policy_stamp: Option<crate::privacy::policy::PolicyStamp>,
}

impl MeetingBrief {
    fn empty(state: BriefState) -> Self {
        Self {
            state,
            title: None,
            starts_at: None,
            strong_match: false,
            thread: None,
            memories: Vec::new(),
            window: None,
            observations_are_heuristic: true,
            policy_stamp: None,
        }
    }
}

fn eligible_meeting_parent(
    record: &crate::storage::MemoryRecord,
    id: &str,
    blocklist: &[String],
    incognito: bool,
) -> bool {
    record.id == id
        && !incognito
        && crate::context_runtime::context_memory_is_visible(record, blocklist)
}

fn current_observations(
    app: &AppState,
    record: &crate::storage::MemoryRecord,
    meeting: &str,
    window: &BriefWindow,
    entry: Option<&crate::storage::VerbatimEntry>,
) -> Vec<crate::proactive_signals::meeting_delta::DatedObservation> {
    let blocklist = app.config.read().blocklist.clone();
    let direct = match crate::memory_review::source::authorized_current_evidence(record, &blocklist)
    {
        Ok(Some(_)) => observations(record, meeting, window.from_ms, window.through_ms, None),
        Ok(None) => Vec::new(),
        Err(_) => return Vec::new(),
    };
    if !direct.is_empty() {
        return direct;
    }
    let Some(entry) = entry else {
        return Vec::new();
    };
    let config = app.config.read();
    if entry.captured_at != record.timestamp
        || !crate::verbatim::readable(
            record,
            &config.verbatim,
            &config.blocklist,
            chrono::Utc::now().timestamp_millis(),
        )
    {
        return Vec::new();
    }
    let text =
        crate::verbatim::cap_text(&entry.text, config.verbatim.max_bytes_per_memory.min(4000));
    observations(
        record,
        meeting,
        window.from_ms,
        window.through_ms,
        Some(&text),
    )
}

fn authorized_undated_observation(
    record: &crate::storage::MemoryRecord,
    meeting: &str,
    blocklist: &[String],
) -> Option<crate::proactive_signals::meeting_delta::DatedObservation> {
    crate::memory_review::source::authorized_current_evidence(record, blocklist)
        .ok()
        .flatten()?;
    undated_observation(record, meeting)
}

#[tauri::command]
pub async fn next_meeting_brief(state: State<'_, Arc<AppState>>) -> Result<MeetingBrief, String> {
    let app = state.inner();
    let policy_stamp = app.privacy_policy.snapshot()?;
    if app.is_incognito.load(Ordering::SeqCst) {
        return Ok(MeetingBrief::empty(BriefState::Private));
    }
    let (enabled, selected) = {
        let config = app.config.read();
        (
            config.proactive_signals.calendar_meeting_prep,
            config.proactive_signals.calendar_ids.clone(),
        )
    };
    if !enabled {
        return Ok(MeetingBrief::empty(BriefState::Off));
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let event = blocking(move || -> Result<_, String> {
        let source = EventKitCalendar;
        if source.status() != CalendarStatus::Granted {
            return Ok(None);
        }
        let calendars = source.calendars()?;
        let ids = calendars_to_read(&calendars, &selected);
        if ids.is_empty() {
            return Ok(Some(None));
        }
        let events = source.events(
            &ids,
            now_ms.saturating_sub(BRIEF_HISTORY_MS),
            now_ms + BRIEF_AHEAD_MS,
        )?;
        let picked = next_event(events.clone(), &ids, now_ms).map(|event| {
            let window = brief_window(&event, &events, now_ms);
            (event, window)
        });
        Ok(Some(picked))
    })
    .await??;
    let Some(events) = event else {
        return Ok(MeetingBrief::empty(BriefState::NoAccess));
    };
    let Some((event, window)) = events else {
        return Ok(MeetingBrief::empty(BriefState::NoMeeting));
    };
    let title = event.title.clone().unwrap_or_default().trim().to_string();

    let request = RetrieveRequest {
        query: title.clone(),
        time: Some(format!("range:{}:{}", window.from_ms, window.through_ms)),
        app: None,
        limit: 32,
    };
    let (_, results) = retrieve_search_results(app, &request)
        .await
        .unwrap_or_default();
    // The gate serializes rehydration and publication with admitted source
    // mutations. The callback itself performs no reads or asynchronous work.
    let _source_guard = app.store.source_projection_guard().await;
    let ids = results.iter().map(|hit| hit.id.clone()).collect::<Vec<_>>();
    let parents = app
        .store
        .get_memories_by_ids(&ids)
        .await
        .map_err(|error| error.to_string())?;
    let blocklist = app.config.read().blocklist.clone();
    let eligible_ids = ids
        .iter()
        .filter(|id| {
            parents.get(*id).is_some_and(|record| {
                eligible_meeting_parent(
                    record,
                    id,
                    &blocklist,
                    app.is_incognito.load(Ordering::SeqCst),
                ) && retained_text_candidate(record, window.from_ms, window.through_ms)
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    let retained = app
        .store
        .verbatim_entries_unchecked(&eligible_ids)
        .await
        .map_err(|error| error.to_string())?;
    let mut groups = Vec::new();
    let mut undated_groups = Vec::new();
    for hit in results {
        let Some(record) = parents.get(&hit.id) else {
            continue;
        };
        if !eligible_meeting_parent(
            record,
            &hit.id,
            &blocklist,
            app.is_incognito.load(Ordering::SeqCst),
        ) {
            continue;
        }
        let mut group = Vec::new();
        for observation in
            current_observations(app, record, &title, &window, retained.get(&record.id))
        {
            group.push(BriefMemory {
                title: if record.app_name.trim().is_empty() {
                    "Source".into()
                } else {
                    record.app_name.clone()
                },
                id: record.id.clone(),
                app_name: record.app_name.clone(),
                timestamp: Some(record.timestamp),
                snippet: observation.quote,
                source_category: observation.category,
                source_line: observation.line,
                source_sha256: (!observation.source_sha256.is_empty())
                    .then_some(observation.source_sha256),
            });
        }
        if !group.is_empty() {
            groups.push(group);
        }
        if let Some(observation) = authorized_undated_observation(record, &title, &blocklist) {
            undated_groups.push(vec![BriefMemory {
                id: record.id.clone(),
                title: if record.app_name.trim().is_empty() {
                    "Source".into()
                } else {
                    record.app_name.clone()
                },
                app_name: record.app_name.clone(),
                timestamp: None,
                snippet: observation.quote,
                source_category: SourceCategory::Recorded,
                source_line: observation.line,
                source_sha256: Some(observation.source_sha256),
            }]);
        }
    }
    let memories = select_sources(groups, undated_groups);
    let brief = MeetingBrief {
        state: BriefState::Ready,
        title: Some(title),
        starts_at: Some(event.starts_at),
        strong_match: !memories.is_empty(),
        thread: None,
        memories,
        window: Some(window),
        observations_are_heuristic: true,
        policy_stamp: Some(policy_stamp.clone()),
    };
    app.privacy_policy
        .publish_if_current(&policy_stamp, || brief)
}

/// Opens System Settings at Privacy and Security, Calendars.
#[tauri::command]
pub async fn open_calendar_privacy_settings() -> Result<(), String> {
    tokio::process::Command::new("open")
        .arg(CALENDAR_PRIVACY_URL)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proactive_signals::calendar::tests::FakeCalendar;

    #[test]
    fn compacted_legacy_record_uses_only_dated_retained_text() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::storage::Store::new(dir.path()).unwrap());
        let state_store = Arc::new(crate::storage::StateStore::new(dir.path()).unwrap());
        let graph = crate::graph::GraphStore::new(store.clone());
        let state = AppState::new(
            dir.path().to_path_buf(),
            crate::config::Config::default(),
            store.clone(),
            state_store,
            graph,
            None,
        );
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let at = chrono::Utc::now().timestamp_millis();
                let record = crate::storage::MemoryRecord {
                    id: "legacy-meeting".into(),
                    timestamp: at,
                    timestamp_start: at,
                    timestamp_end: at,
                    day_bucket: "2026-11-30".into(),
                    app_name: "Editor".into(),
                    window_title: "Authentication migration".into(),
                    source_type: "screen".into(),
                    summary_source: "llm".into(),
                    snippet: "Generated description".into(),
                    clean_text: "Authentication migration status text".into(),
                    raw_evidence: String::new(),
                    embedding: vec![0.1; 384],
                    ..Default::default()
                };
                store
                    .add_batch_preserving_ids(&[record.clone()])
                    .await
                    .unwrap();
                store
                    .put_verbatim(&[crate::storage::VerbatimEntry {
                        memory_id: record.id.clone(),
                        text: "Authentication migration: rollout is waiting for review".into(),
                        captured_at: at,
                    }])
                    .await
                    .unwrap();
                let parent = store.get_memory_by_id(&record.id).await.unwrap().unwrap();
                assert_ne!(
                    parent.clean_text,
                    "Authentication migration: rollout is waiting for review"
                );
                let window = BriefWindow {
                    kind: crate::proactive_signals::calendar::BriefWindowKind::Recent,
                    from_ms: at - 1,
                    through_ms: at + 1,
                };
                let guard = store.source_projection_guard().await;
                let entries = store
                    .verbatim_entries_unchecked(&[parent.id.clone()])
                    .await
                    .unwrap();
                let result = current_observations(
                    &state,
                    &parent,
                    "Authentication migration",
                    &window,
                    entries.get(&parent.id),
                );
                drop(guard);
                assert_eq!(result.len(), 1);
                assert_eq!(result[0].category, SourceCategory::CapturedText);
                assert_eq!(
                    result[0].quote,
                    "Authentication migration: rollout is waiting for review"
                );
                store
                    .put_verbatim(&[crate::storage::VerbatimEntry {
                        memory_id: record.id.clone(),
                        text: "Authentication migration: stale passage".into(),
                        captured_at: at - 1,
                    }])
                    .await
                    .unwrap();
                let guard = store.source_projection_guard().await;
                let entries = store
                    .verbatim_entries_unchecked(&[parent.id.clone()])
                    .await
                    .unwrap();
                let stale = current_observations(
                    &state,
                    &parent,
                    "Authentication migration",
                    &window,
                    entries.get(&parent.id),
                );
                drop(guard);
                assert!(stale.is_empty());
            });
    }

    #[test]
    fn source_rows_are_interleaved_before_one_source_consumes_the_limit() {
        let row = |id: &str, line| BriefMemory {
            id: id.into(),
            title: id.into(),
            app_name: "Editor".into(),
            timestamp: Some(1),
            snippet: format!("line {line}"),
            source_category: SourceCategory::Recorded,
            source_line: line,
            source_sha256: None,
        };
        let selected = select_sources(
            vec![
                (1..=6).map(|line| row("first", line)).collect(),
                vec![row("second", 1)],
            ],
            vec![],
        );
        assert_eq!(selected.len(), BRIEF_MEMORIES);
        assert_eq!(selected[1].id, "second");
    }

    #[test]
    fn meeting_undated_context_requires_permitted_bound_original_source() {
        let mut record = crate::storage::MemoryRecord {
            id: "source".into(),
            app_name: "Editor".into(),
            window_title: "Private roadmap".into(),
            source_type: "screen".into(),
            clean_text: "Authentication migration requires review before rollout.".into(),
            ..Default::default()
        };
        crate::memory_review::source::seed_test_source(&mut record);
        crate::memory_review::source::stamp_current_source_origin(&mut record);
        record.consolidated_from.push("older".into());
        record.window_title = "Public roadmap".into();
        assert!(authorized_undated_observation(&record, "Authentication migration", &[]).is_some());
        assert!(authorized_undated_observation(
            &record,
            "Authentication migration",
            &["private".into()]
        )
        .is_none());
        let mut raw: serde_json::Value = serde_json::from_str(&record.raw_evidence).unwrap();
        raw.as_object_mut()
            .unwrap()
            .remove("source_evidence_origin");
        record.raw_evidence = raw.to_string();
        assert!(authorized_undated_observation(&record, "Authentication migration", &[]).is_none());
    }

    #[test]
    fn meeting_parent_authorization_rejects_blocked_deleted_and_aliases() {
        let mut record = crate::storage::MemoryRecord {
            id: "current".into(),
            app_name: "Editor".into(),
            window_title: "Authentication migration".into(),
            clean_text: "Authentication migration planning and deployment verification.".into(),
            raw_evidence: "{}".into(),
            source_type: "screen".into(),
            ..Default::default()
        };
        assert!(eligible_meeting_parent(&record, "current", &[], false));
        assert!(!eligible_meeting_parent(&record, "old", &[], false));
        assert!(!eligible_meeting_parent(
            &record,
            "current",
            &["editor".into()],
            false
        ));
        assert!(!eligible_meeting_parent(&record, "current", &[], true));
        record.is_soft_deleted = true;
        assert!(!eligible_meeting_parent(&record, "current", &[], false));
    }

    #[test]
    fn dated_rows_take_priority_and_undated_rows_share_budget_and_deduplicate() {
        let row = |id: &str, line: u32, timestamp: Option<i64>| BriefMemory {
            id: id.into(),
            title: id.into(),
            app_name: "Editor".into(),
            timestamp,
            snippet: format!("line {line}"),
            source_category: SourceCategory::Recorded,
            source_line: line,
            source_sha256: Some("a".repeat(64)),
        };
        let dated = vec![vec![row("dated", 1, Some(10)), row("dated", 2, Some(10))]];
        let undated = (1..=7)
            .map(|line| vec![row("merged", line, None)])
            .collect();
        let selected = select_sources(dated, undated);
        assert_eq!(selected.len(), 6);
        assert_eq!(
            selected
                .iter()
                .filter(|item| item.timestamp.is_some())
                .count(),
            2
        );
        assert_eq!(
            selected.iter().filter(|item| item.source_line == 1).count(),
            1
        );
        assert_eq!(selected.last().unwrap().source_line, 6);
    }

    #[test]
    fn turning_on_asks_for_access_and_stays_on_only_when_granted() {
        let fake = FakeCalendar::granted(Vec::new());
        assert_eq!(
            switch_calendar_prep(&fake, true),
            CalendarPrepState {
                enabled: true,
                status: CalendarStatus::Granted
            }
        );
        assert_eq!(fake.prompts.get(), 1);

        for status in [
            CalendarStatus::Denied,
            CalendarStatus::Restricted,
            CalendarStatus::NotDetermined,
        ] {
            let mut fake = FakeCalendar::granted(Vec::new());
            fake.status = status;
            assert_eq!(
                switch_calendar_prep(&fake, true),
                CalendarPrepState {
                    enabled: false,
                    status
                }
            );
        }
    }

    #[test]
    fn turning_off_asks_for_nothing() {
        let fake = FakeCalendar::granted(Vec::new());
        assert!(!switch_calendar_prep(&fake, false).enabled);
        assert_eq!(fake.prompts.get(), 0);
    }
}
