//! Fair admission to one resident model backend, shared by its request handles.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Priority {
    Foreground,
    Background,
}

#[derive(Default)]
pub(crate) struct AdmissionGate {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    foreground: VecDeque<u64>,
    background: VecDeque<u64>,
    next_ticket: u64,
    active: bool,
    active_foreground: bool,
    foreground_streak: usize,
}

impl State {
    fn next(&self) -> Option<(Priority, u64)> {
        if self.active {
            return None;
        }
        // Prefer foreground work, but let a waiting background call through
        // after four foreground admissions. Queue fronts preserve class FIFO.
        match (self.foreground.front(), self.background.front()) {
            (Some(&foreground), background)
                if background.is_none() || self.foreground_streak < 4 =>
            {
                Some((Priority::Foreground, foreground))
            }
            (_, Some(&background)) => Some((Priority::Background, background)),
            _ => None,
        }
    }

    fn remove(&mut self, priority: Priority, ticket: u64) {
        let queue = match priority {
            Priority::Foreground => &mut self.foreground,
            Priority::Background => &mut self.background,
        };
        queue.retain(|queued| *queued != ticket);
    }

    fn start(&mut self, priority: Priority) {
        match priority {
            Priority::Foreground => {
                self.foreground.pop_front();
                self.foreground_streak = (self.foreground_streak + 1).min(4);
            }
            Priority::Background => {
                self.background.pop_front();
                self.foreground_streak = 0;
            }
        }
        self.active = true;
        self.active_foreground = priority == Priority::Foreground;
    }
}

impl AdmissionGate {
    /// Includes an active foreground call so idle work does not join its queue.
    pub(crate) fn foreground_pending(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.active_foreground || !state.foreground.is_empty())
            .unwrap_or(true)
    }

    pub(crate) fn enter(&self, priority: Priority) -> Result<Permit<'_>, String> {
        self.enter_inner(priority, None)?
            .ok_or_else(|| "Uncontrolled model admission was cancelled".to_string())
    }

    /// Cancellation is checked before admission and while waiting. Removing
    /// the ticket is essential: an abandoned queue front would block its class.
    pub(crate) fn enter_cancellable(
        &self,
        priority: Priority,
        should_stop: impl Fn() -> bool,
    ) -> Result<Option<Permit<'_>>, String> {
        self.enter_inner(priority, Some(&should_stop))
    }

    fn enter_inner(
        &self,
        priority: Priority,
        should_stop: Option<&dyn Fn() -> bool>,
    ) -> Result<Option<Permit<'_>>, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "Model admission lock poisoned")?;
        let ticket = state.next_ticket;
        state.next_ticket = ticket
            .checked_add(1)
            .ok_or("Model admission tickets exhausted")?;
        match priority {
            Priority::Foreground => state.foreground.push_back(ticket),
            Priority::Background => state.background.push_back(ticket),
        }
        loop {
            if should_stop.is_some_and(|stop| stop()) {
                state.remove(priority, ticket);
                self.changed.notify_all();
                return Ok(None);
            }
            if state.next() == Some((priority, ticket)) {
                state.start(priority);
                return Ok(Some(Permit { gate: self }));
            }
            // Uncontrolled embedding calls keep their event-driven wait. A
            // controlled text call polls its existing deadline/cancel flag.
            let waited = if should_stop.is_some() {
                self.changed
                    .wait_timeout(state, Duration::from_millis(50))
                    .map(|(state, _)| state)
                    .map_err(|error| error.into_inner().0)
            } else {
                self.changed.wait(state).map_err(|error| error.into_inner())
            };
            state = match waited {
                Ok(state) => state,
                Err(mut state) => {
                    state.remove(priority, ticket);
                    self.changed.notify_all();
                    return Err("Model admission lock poisoned".to_string());
                }
            };
        }
    }
}

pub(crate) struct Permit<'a> {
    gate: &'a AdmissionGate,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.active = false;
        state.active_foreground = false;
        self.gate.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Barrier,
    };
    use std::time::Duration;

    #[test]
    fn foreground_presence_tracks_active_and_queued_requests() {
        let gate = AdmissionGate::default();
        assert!(!gate.foreground_pending());
        let background = gate.enter(Priority::Background).unwrap();
        assert!(!gate.foreground_pending());
        gate.state.lock().unwrap().foreground.push_back(99);
        assert!(gate.foreground_pending());
        gate.state.lock().unwrap().foreground.clear();
        drop(background);
        let foreground = gate.enter(Priority::Foreground).unwrap();
        assert!(gate.foreground_pending());
        drop(foreground);
        assert!(!gate.foreground_pending());
    }

    #[test]
    fn foreground_passes_an_older_waiting_background_request() {
        let state = State {
            foreground: VecDeque::from([1, 2]),
            background: VecDeque::from([0]),
            ..Default::default()
        };
        assert_eq!(state.next(), Some((Priority::Foreground, 1)));
    }

    #[test]
    fn waiting_background_runs_after_four_foreground_admissions() {
        let mut state = State {
            foreground: VecDeque::from([0, 1, 2, 3, 4, 5]),
            background: VecDeque::from([6, 7]),
            ..Default::default()
        };
        for ticket in 0..4 {
            assert_eq!(state.next(), Some((Priority::Foreground, ticket)));
            state.start(Priority::Foreground);
            assert_eq!(state.next(), None, "one active backend call");
            state.active = false;
        }
        assert_eq!(state.next(), Some((Priority::Background, 6)));
        state.start(Priority::Background);
        state.active = false;
        assert_eq!(state.next(), Some((Priority::Foreground, 4)));
    }

    #[test]
    fn each_priority_keeps_fifo_order_and_runs_without_the_other() {
        for priority in [Priority::Foreground, Priority::Background] {
            let mut state = State::default();
            match priority {
                Priority::Foreground => state.foreground = VecDeque::from([7, 8, 9]),
                Priority::Background => state.background = VecDeque::from([7, 8, 9]),
            }
            for ticket in [7, 8, 9] {
                assert_eq!(state.next(), Some((priority, ticket)));
                state.start(priority);
                state.active = false;
            }
            assert_eq!(state.next(), None);
        }
    }

    #[test]
    fn threads_never_hold_two_backend_permits() {
        let gate = Arc::new(AdmissionGate::default());
        let active = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(7));
        let (entered_tx, entered_rx) = mpsc::channel();
        let mut releases = Vec::new();
        let mut handles = Vec::new();
        for id in 0..6 {
            let gate = gate.clone();
            let active = active.clone();
            let barrier = barrier.clone();
            let entered = entered_tx.clone();
            let (release_tx, release_rx) = mpsc::channel();
            releases.push(release_tx);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let priority = if id % 2 == 0 {
                    Priority::Foreground
                } else {
                    Priority::Background
                };
                let _permit = gate.enter(priority).unwrap();
                assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
                entered.send(id).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(active.fetch_sub(1, Ordering::SeqCst), 1);
            }));
        }
        drop(entered_tx);
        barrier.wait();
        for _ in 0..6 {
            let id = entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("next backend permit");
            assert_eq!(active.load(Ordering::SeqCst), 1);
            releases[id].send(()).unwrap();
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn cancelling_a_waiter_removes_its_ticket_without_releasing_the_active_call() {
        use std::sync::atomic::AtomicBool;

        let gate = Arc::new(AdmissionGate::default());
        let active = gate.enter(Priority::Background).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (queued_tx, queued_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker_gate = Arc::clone(&gate);
        let worker_cancelled = Arc::clone(&cancelled);
        let worker = std::thread::spawn(move || {
            let result = worker_gate.enter_cancellable(Priority::Foreground, || {
                let _ = queued_tx.send(());
                worker_cancelled.load(Ordering::SeqCst)
            });
            done_tx.send(result.unwrap().is_none()).unwrap();
        });
        queued_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        cancelled.store(true, Ordering::SeqCst);
        gate.changed.notify_all();
        assert!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        worker.join().unwrap();
        {
            let state = gate.state.lock().unwrap();
            assert!(state.active);
            assert!(state.foreground.is_empty());
        }
        drop(active);
        let _next = gate.enter(Priority::Foreground).unwrap();
    }

    #[test]
    fn expired_waiter_does_not_stay_in_front_of_later_work() {
        let gate = AdmissionGate::default();
        let active = gate.enter(Priority::Background).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_millis(1);
        assert!(gate
            .enter_cancellable(Priority::Foreground, || std::time::Instant::now()
                >= deadline)
            .unwrap()
            .is_none());
        assert!(gate.state.lock().unwrap().foreground.is_empty());
        drop(active);
        let _next = gate.enter(Priority::Foreground).unwrap();
    }

    #[test]
    fn cancellation_wins_over_an_immediately_available_permit() {
        let gate = AdmissionGate::default();
        assert!(gate
            .enter_cancellable(Priority::Foreground, || true)
            .unwrap()
            .is_none());
        let state = gate.state.lock().unwrap();
        assert!(!state.active);
        assert_eq!(state.foreground_streak, 0);
        assert!(state.foreground.is_empty());
    }

    #[test]
    fn removing_the_front_ticket_keeps_remaining_class_fifo() {
        let mut state = State {
            foreground: VecDeque::from([0, 1, 2]),
            background: VecDeque::from([3]),
            ..Default::default()
        };
        state.remove(Priority::Foreground, 0);
        assert_eq!(state.next(), Some((Priority::Foreground, 1)));
        state.remove(Priority::Foreground, 2);
        assert_eq!(state.foreground, VecDeque::from([1]));
    }

    #[test]
    fn result_error_releases_the_next_waiter() {
        let gate = Arc::new(AdmissionGate::default());
        let held = gate.enter(Priority::Foreground).unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        let worker_gate = gate.clone();
        let worker = std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let _permit = worker_gate.enter(Priority::Background)?;
                Err("synthetic backend error".into())
            })();
            assert_eq!(result.unwrap_err(), "synthetic backend error");
            let _next = worker_gate.enter(Priority::Foreground).unwrap();
            done_tx.send(()).unwrap();
        });
        drop(held);
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("permit released after error");
        worker.join().unwrap();
    }
}
