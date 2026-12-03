//! Session-scoped publication fencing for current privacy policy.
//!
//! Snapshot before reading inputs, bind the native cancellation token, then
//! publish under the same generation after dependency authorization. The gate
//! never spans persistence, source reads, model work or an await. Callbacks must
//! not acquire config locks: writers acquire config before this gate.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

const POLICY_CHANGED: &str = "Privacy settings changed. Run the question again.";
const MUTATION_PENDING: &str = "Private data is being removed. Try again when removal finishes.";
const MUTATION_ABANDONED: &str = "Data removal was interrupted. Restart FNDR before asking again.";
const MAX_CANCELLATIONS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PolicyStamp {
    pub session: String,
    pub generation: u64,
}

pub struct PolicyRuntime {
    session: String,
    state: Mutex<PolicyState>,
}

#[derive(Default)]
struct PolicyState {
    generation: u64,
    pending: usize,
    abandoned: bool,
    cancellations: Vec<Weak<AtomicBool>>,
}

impl Default for PolicyRuntime {
    fn default() -> Self {
        Self {
            session: uuid::Uuid::new_v4().to_string(),
            state: Mutex::new(PolicyState::default()),
        }
    }
}

impl PolicyRuntime {
    fn stamp(&self, state: &PolicyState) -> PolicyStamp {
        PolicyStamp {
            session: self.session.clone(),
            generation: state.generation,
        }
    }

    pub fn snapshot(&self) -> Result<PolicyStamp, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| MUTATION_ABANDONED.to_string())?;
        state.ready()?;
        Ok(self.stamp(&state))
    }

    /// Event stamp even while an erasure is pending. This does not grant access.
    pub fn current_stamp(&self) -> PolicyStamp {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.stamp(&state)
    }

    pub fn is_current(&self, stamp: &PolicyStamp) -> bool {
        self.publish_if_current(stamp, || ()).is_ok()
    }

    pub fn bind_cancel(
        &self,
        stamp: &PolicyStamp,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| MUTATION_ABANDONED.to_string())?;
        if let Err(error) = self.check(&state, stamp) {
            cancelled.store(true, Ordering::SeqCst);
            return Err(error);
        }
        state.cancellations.retain(|token| token.strong_count() > 0);
        if state
            .cancellations
            .iter()
            .any(|token| token.ptr_eq(&Arc::downgrade(cancelled)))
        {
            return Ok(());
        }
        if state.cancellations.len() >= MAX_CANCELLATIONS {
            cancelled.store(true, Ordering::SeqCst);
            return Err("Too many active answers. Stop an answer and try again.".into());
        }
        state.cancellations.push(Arc::downgrade(cancelled));
        Ok(())
    }

    /// The callback is only synchronous publication admission/enqueueing.
    /// It must not perform source/config reads, blocking I/O or asynchronous work.
    pub fn publish_if_current<T>(
        &self,
        stamp: &PolicyStamp,
        publish: impl FnOnce() -> T,
    ) -> Result<T, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| MUTATION_ABANDONED.to_string())?;
        self.check(&state, stamp)?;
        Ok(publish())
    }

    fn check(&self, state: &PolicyState, stamp: &PolicyStamp) -> Result<(), String> {
        state.ready()?;
        if stamp.session != self.session || stamp.generation != state.generation {
            return Err(POLICY_CHANGED.into());
        }
        Ok(())
    }

    /// Commit an already-persisted policy or an atomic private-mode transition.
    /// Return true only for an effective policy change. Persistence happens first.
    pub(crate) fn commit(&self, change: impl FnOnce() -> bool) -> Option<PolicyStamp> {
        let mut state = self
            .state
            .lock()
            .expect("privacy publication gate poisoned");
        if !change() {
            return None;
        }
        state.advance();
        Some(self.stamp(&state))
    }

    pub fn begin_destructive(&self) -> DestructiveMutation<'_> {
        let mut state = self
            .state
            .lock()
            .expect("privacy publication gate poisoned");
        state.pending += 1;
        state.advance();
        DestructiveMutation {
            policy: self,
            finished: false,
        }
    }
}

impl PolicyState {
    fn ready(&self) -> Result<(), String> {
        if self.abandoned {
            return Err(MUTATION_ABANDONED.into());
        }
        if self.pending > 0 {
            return Err(MUTATION_PENDING.into());
        }
        Ok(())
    }

    fn advance(&mut self) {
        match self.generation.checked_add(1) {
            Some(next) => self.generation = next,
            None => self.abandoned = true,
        }
        for cancelled in self
            .cancellations
            .drain(..)
            .filter_map(|token| token.upgrade())
        {
            cancelled.store(true, Ordering::SeqCst);
        }
    }
}

/// Must finish only after the underlying I/O has settled, including error cases.
/// Dropping an await can leave native/store work running, so abandonment stays
/// fail-closed for this app session instead of reopening publication too soon.
#[must_use]
pub struct DestructiveMutation<'a> {
    policy: &'a PolicyRuntime,
    finished: bool,
}

impl DestructiveMutation<'_> {
    pub fn finish(mut self) {
        let mut state = self
            .policy
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending -= 1;
        state.advance();
        self.finished = true;
    }
}

impl Drop for DestructiveMutation<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut state = self
                .policy
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.pending -= 1;
            state.abandoned = true;
            state.advance();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[test]
    fn revoke_then_restore_rejects_original_answer_and_cancels_work() {
        let policy = PolicyRuntime::default();
        let before = policy.snapshot().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        policy.bind_cancel(&before, &cancelled).unwrap();
        policy.commit(|| true);
        policy.commit(|| true);
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(policy
            .publish_if_current(&before, || "stale answer")
            .is_err());
        let after = policy.snapshot().unwrap();
        assert_eq!(after.generation, before.generation + 2);
        assert_eq!(
            policy
                .publish_if_current(&after, || "fresh answer")
                .unwrap(),
            "fresh answer"
        );
    }

    #[test]
    fn destructive_mutation_blocks_admission_until_all_owners_finish() {
        let policy = PolicyRuntime::default();
        let before = policy.snapshot().unwrap();
        let first = policy.begin_destructive();
        let second = policy.begin_destructive();
        assert!(policy.snapshot().is_err());
        assert!(policy.publish_if_current(&before, || ()).is_err());
        first.finish();
        assert!(policy.snapshot().is_err());
        second.finish();
        assert!(policy.snapshot().is_ok());
        assert!(!policy.is_current(&before));
    }

    #[test]
    fn dropped_destructive_owner_fails_closed_even_if_another_finishes() {
        let policy = PolicyRuntime::default();
        let abandoned = policy.begin_destructive();
        let other = policy.begin_destructive();
        drop(abandoned);
        other.finish();
        assert!(policy.snapshot().unwrap_err().contains("Restart"));
    }

    #[test]
    fn unchanged_policy_does_not_cancel_or_advance() {
        let policy = PolicyRuntime::default();
        let before = policy.snapshot().unwrap();
        assert!(policy.commit(|| false).is_none());
        assert!(policy.is_current(&before));
    }

    #[test]
    fn old_session_stamp_is_never_accepted() {
        let first = PolicyRuntime::default();
        let second = PolicyRuntime::default();
        assert!(!second.is_current(&first.snapshot().unwrap()));
    }

    #[test]
    fn publication_and_mutation_have_one_serialized_order() {
        use std::sync::mpsc;
        let policy = Arc::new(PolicyRuntime::default());
        let before = policy.snapshot().unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let publishing = Arc::clone(&policy);
        let publish = std::thread::spawn(move || {
            publishing.publish_if_current(&before, || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });
        entered_rx.recv().unwrap();
        let changing = Arc::clone(&policy);
        let change = std::thread::spawn(move || changing.commit(|| true));
        release_tx.send(()).unwrap();
        assert!(publish.join().unwrap().is_ok());
        change.join().unwrap();
        assert_eq!(policy.snapshot().unwrap().generation, 1);
    }
}
