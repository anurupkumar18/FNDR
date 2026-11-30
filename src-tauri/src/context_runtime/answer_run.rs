//! Ephemeral Ask run ownership. No conversation or captured text is persisted here.

use crate::inference::InferenceRunControl;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_RECENT: usize = 256;
const RECENT_TTL: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct RunKey {
    pub window: String,
    pub chat: String,
    pub run: String,
}

#[derive(Default)]
pub struct RunRegistry {
    entries: Mutex<Entries>,
}

#[derive(Default)]
struct Entries {
    active: HashMap<RunKey, Entry>,
    recent: HashMap<RunKey, Instant>,
}

struct Entry {
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
    ticket: String,
    claimed: bool,
}

impl RunRegistry {
    pub fn register(&self, key: RunKey, deadline: Instant) -> Result<String, String> {
        if [&key.window, &key.chat, &key.run]
            .iter()
            .any(|id| id.is_empty() || id.len() > 160)
        {
            return Err("Invalid answer run identity.".into());
        }
        let mut entries = self.entries.lock();
        entries.prune();
        if entries.active.contains_key(&key) || entries.recent.contains_key(&key) {
            return Err("Answer run already started or stopped.".into());
        }
        if entries.active.len() >= MAX_RECENT {
            return Err("Too many answer runs.".into());
        }
        for (other, entry) in &entries.active {
            if other.window == key.window && other.chat == key.chat {
                entry.cancelled.store(true, Ordering::SeqCst);
            }
        }
        let ticket = uuid::Uuid::new_v4().to_string();
        entries.active.insert(
            key,
            Entry {
                cancelled: Arc::new(AtomicBool::new(false)),
                deadline,
                ticket: ticket.clone(),
                claimed: false,
            },
        );
        Ok(ticket)
    }

    pub fn start(&self, key: RunKey, ticket: &str) -> Result<RunGuard<'_>, String> {
        let mut entries = self.entries.lock();
        entries.prune();
        let entry = entries
            .active
            .get_mut(&key)
            .ok_or("Answer registration expired.")?;
        if entry.claimed || entry.ticket != ticket || entry.cancelled.load(Ordering::SeqCst) {
            return Err("Answer run already started or stopped.".into());
        }
        entry.claimed = true;
        Ok(RunGuard {
            registry: self,
            key,
            control: InferenceRunControl {
                cancelled: Arc::clone(&entry.cancelled),
                deadline: entry.deadline,
            },
        })
    }

    pub fn stop(&self, key: RunKey) {
        if [&key.window, &key.chat, &key.run]
            .iter()
            .any(|id| id.is_empty() || id.len() > 160)
        {
            return;
        }
        let mut entries = self.entries.lock();
        entries.prune();
        if let Some(entry) = entries.active.get(&key) {
            entry.cancelled.store(true, Ordering::SeqCst);
        }
        entries.remember(key);
    }
}

impl Entries {
    fn prune(&mut self) {
        self.recent.retain(|_, at| at.elapsed() < RECENT_TTL);
        self.active
            .retain(|_, entry| entry.claimed || entry.deadline > Instant::now());
    }

    fn remember(&mut self, key: RunKey) {
        if self.recent.len() >= MAX_RECENT {
            if let Some(oldest) = self
                .recent
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(key, _)| key.clone())
            {
                self.recent.remove(&oldest);
            }
        }
        self.recent.insert(key, Instant::now());
    }
}

pub struct RunGuard<'a> {
    registry: &'a RunRegistry,
    key: RunKey,
    pub(crate) control: InferenceRunControl,
}

impl RunGuard<'_> {
    pub fn finish(&self) -> Result<(), String> {
        let mut entries = self.registry.entries.lock();
        self.control.check()?;
        if !entries
            .active
            .get(&self.key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.cancelled, &self.control.cancelled))
        {
            return Err("Answer stopped.".into());
        }
        entries.active.remove(&self.key);
        entries.remember(self.key.clone());
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ConversationScope {
    pub user_intent: String,
    pub app: Option<String>,
    pub time: Option<String>,
}

/// Only a small anaphoric question inherits the previous user question.
/// All other questions are treated as a new topic.
pub fn scoped_query(
    question: &str,
    previous: Option<&ConversationScope>,
) -> Result<(String, ConversationScope), String> {
    let question = question.trim();
    if question.is_empty() || question.len() > 512 {
        return Err("Invalid question.".into());
    }
    let normalized = question
        .trim_end_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace())
        .to_ascii_lowercase();
    let followup = matches!(
        normalized.as_str(),
        "why"
            | "how"
            | "when"
            | "where"
            | "who"
            | "what happened"
            | "why was that"
            | "how was that"
            | "tell me more"
            | "open the implementation"
    );
    let prior = previous.filter(|scope| {
        !scope.user_intent.trim().is_empty()
            && scope.user_intent.len() <= 512
            && scope.app.as_ref().is_none_or(|s| s.len() <= 160)
            && scope.time.as_ref().is_none_or(|s| s.len() <= 160)
    });
    let intent = if followup {
        prior.map(|s| s.user_intent.as_str()).unwrap_or(question)
    } else {
        question
    };
    let scope = ConversationScope {
        user_intent: intent.to_string(),
        app: None,
        time: None,
    };
    let retrieval_query = if followup && prior.is_some() {
        format!("{} {}", intent, question)
    } else {
        question.to_string()
    };
    Ok((retrieval_query, scope))
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        self.control.cancelled.store(true, Ordering::SeqCst);
        let mut entries = self.registry.entries.lock();
        if entries
            .active
            .get(&self.key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.cancelled, &self.control.cancelled))
        {
            entries.active.remove(&self.key);
            entries.remember(self.key.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(chat: &str, run: &str) -> RunKey {
        RunKey {
            window: "main".into(),
            chat: chat.into(),
            run: run.into(),
        }
    }

    #[test]
    fn registration_precedes_work_and_duplicate_ids_never_start() {
        let registry = RunRegistry::default();
        let deadline = Instant::now() + Duration::from_secs(60);
        assert!(registry.start(key("chat", "missing"), "fake").is_err());
        let ticket = registry.register(key("chat", "a"), deadline).unwrap();
        assert!(registry.register(key("chat", "a"), deadline).is_err());
        assert!(registry.start(key("chat", "a"), "invalid-ticket").is_err());
        registry.stop(key("chat", "a"));
        assert!(registry.start(key("chat", "a"), &ticket).is_err());
        registry.stop(key("chat", "early"));
        assert!(registry.register(key("chat", "early"), deadline).is_err());
    }

    #[test]
    fn a_stop_b_and_old_cleanup_cannot_cancel_b_or_another_chat() {
        let registry = RunRegistry::default();
        let deadline = Instant::now() + Duration::from_secs(60);
        let a_ticket = registry.register(key("chat", "a"), deadline).unwrap();
        let a = registry.start(key("chat", "a"), &a_ticket).unwrap();
        assert!(registry.start(key("chat", "a"), &a_ticket).is_err());
        let other_ticket = registry.register(key("other", "a"), deadline).unwrap();
        let other = registry.start(key("other", "a"), &other_ticket).unwrap();
        registry.stop(key("chat", "a"));
        let b_ticket = registry.register(key("chat", "b"), deadline).unwrap();
        let b = registry.start(key("chat", "b"), &b_ticket).unwrap();
        drop(a);
        assert!(!b.control.cancelled.load(Ordering::SeqCst));
        assert!(!other.control.cancelled.load(Ordering::SeqCst));
        assert_eq!(registry.entries.lock().active.len(), 2);
    }

    #[test]
    fn followup_inherits_only_bounded_user_intent_and_new_topic_wins() {
        let (_, first) = scoped_query("authentication decision", None).unwrap();
        let (query, next) = scoped_query("Why?", Some(&first)).unwrap();
        assert_eq!(query, "authentication decision Why?");
        assert_eq!(next, first);
        let (query, _) = scoped_query("Open the implementation.", Some(&next)).unwrap();
        assert_eq!(query, "authentication decision Open the implementation.");
        let (query, switched) = scoped_query("deployment timeline", Some(&first)).unwrap();
        assert_eq!(query, "deployment timeline");
        assert_eq!(switched.user_intent, "deployment timeline");
        assert!(scoped_query(&"a".repeat(513), None).is_err());
    }

    #[test]
    fn dropped_request_cancels_owned_native_token_and_bounds_recent_ids() {
        let registry = RunRegistry::default();
        let ticket = registry
            .register(key("chat", "a"), Instant::now() + Duration::from_secs(60))
            .unwrap();
        let run = registry.start(key("chat", "a"), &ticket).unwrap();
        let token = Arc::clone(&run.control.cancelled);
        drop(run);
        assert!(token.load(Ordering::SeqCst));
        assert!(registry.entries.lock().active.is_empty());
        for id in 0..MAX_RECENT * 2 {
            registry.stop(key("chat", &id.to_string()));
        }
        assert_eq!(registry.entries.lock().recent.len(), MAX_RECENT);
    }
}
