//! Meeting prep from the calendar (ADR 029): its switch and macOS calendar
//! access. The calendar is read on this Mac only; see
//! `proactive_signals::calendar`.

use crate::context_runtime::{retrieve_search_results, RetrieveRequest};
use crate::proactive_signals::calendar::{
    brief_window, calendars_to_read, next_event, BriefWindow, CalendarSource, CalendarStatus,
    BRIEF_AHEAD_MS, BRIEF_HISTORY_MS,
};
use crate::proactive_signals::eventkit::EventKitCalendar;
use crate::proactive_signals::meeting_delta::{observations, SourceCategory};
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
    pub timestamp: i64,
    pub snippet: String,
    pub source_category: SourceCategory,
    pub source_line: u32,
    pub source_sha256: Option<String>,
}

fn interleave_sources(groups: Vec<Vec<BriefMemory>>) -> Vec<BriefMemory> {
    let mut groups = groups
        .into_iter()
        .map(std::collections::VecDeque::from)
        .collect::<Vec<_>>();
    let mut selected = Vec::new();
    while selected.len() < BRIEF_MEMORIES {
        let before = selected.len();
        for group in &mut groups {
            if let Some(item) = group.pop_front() {
                selected.push(item);
            }
            if selected.len() == BRIEF_MEMORIES {
                break;
            }
        }
        if selected.len() == before {
            break;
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
    let mut groups = Vec::new();
    for hit in results {
        let Some(record) = app
            .store
            .get_memory_by_id(&hit.id)
            .await
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        if record.id != hit.id {
            continue;
        }
        let permitted = {
            let config = app.config.read();
            !app.is_incognito.load(Ordering::SeqCst)
                && crate::context_runtime::context_memory_is_visible(&record, &config.blocklist)
        };
        if !permitted {
            continue;
        }
        let mut group = Vec::new();
        for observation in observations(&record, &title, window.from_ms, window.through_ms) {
            group.push(BriefMemory {
                title: if record.window_title.trim().is_empty() {
                    record.app_name.clone()
                } else {
                    record.window_title.clone()
                },
                id: record.id.clone(),
                app_name: record.app_name.clone(),
                timestamp: record.timestamp,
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
    }
    let memories = interleave_sources(groups);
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
    fn source_rows_are_interleaved_before_one_source_consumes_the_limit() {
        let row = |id: &str, line| BriefMemory {
            id: id.into(),
            title: id.into(),
            app_name: "Editor".into(),
            timestamp: 1,
            snippet: format!("line {line}"),
            source_category: SourceCategory::Recorded,
            source_line: line,
            source_sha256: None,
        };
        let selected = interleave_sources(vec![
            (1..=6).map(|line| row("first", line)).collect(),
            vec![row("second", 1)],
        ]);
        assert_eq!(selected.len(), BRIEF_MEMORIES);
        assert_eq!(selected[1].id, "second");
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
