//! Smart Fill's bounded configured-provider attempt and on-device fallback.
use super::form::FieldInfo;
use crate::{inference::InferenceRunControl, profile_facts::Detail};
use std::{future::Future, sync::atomic::Ordering, time::Duration};

pub(super) const STOPPED: &str = "Smart Fill stopped because the request changed or timed out.";

/// One deadline covers setup, provider work, queueing and local work. Dropping
/// a native waiter is not native preemption; the same token reaches its owner.
pub(super) async fn current<T>(
    control: &InferenceRunControl,
    admitted: impl Fn() -> bool,
    future: impl Future<Output = T>,
) -> Result<T, String> {
    tokio::pin!(future);
    loop {
        if control.check().is_err() || !admitted() {
            control.cancelled.store(true, Ordering::SeqCst);
            return Err(STOPPED.into());
        }
        tokio::select! {
            biased;
            _ = tokio::time::sleep(Duration::from_millis(20)) => {},
            value = &mut future => {
                if control.check().is_err() || !admitted() {
                    control.cancelled.store(true, Ordering::SeqCst);
                    return Err(STOPPED.into());
                }
                return Ok(value);
            }
        }
    }
}

pub(super) struct Answer {
    pub raw: String,
    pub local: bool,
}

/// Keep a working configured route. Its errors are not suitable overlay copy.
/// A cancelled/stale/expired request never starts the second backend.
pub(super) async fn answer<R, L>(
    control: &InferenceRunControl,
    admitted: impl Fn() -> bool,
    remote: impl FnOnce() -> R,
    local: impl FnOnce() -> L,
    progress: impl Fn(&str),
) -> Result<Answer, String>
where
    R: Future<Output = Result<String, String>>,
    L: Future<Output = Result<String, String>>,
{
    progress("Configured AI");
    match current(control, &admitted, async { remote().await }).await? {
        Ok(raw) => Ok(Answer { raw, local: false }),
        Err(_) => {
            if control.check().is_err() || !admitted() {
                return Err(STOPPED.into());
            }
            progress("On-device");
            let raw = current(control, &admitted, async { local().await }).await??;
            Ok(Answer { raw, local: true })
        }
    }
}

/// Exact basic fields only. No model chooses a person's identity, derives a
/// name from another field, or resolves contradictory saved values by recency.
pub(super) fn basic_values(fields: &[FieldInfo], details: &[Detail]) -> Vec<(usize, String)> {
    fields
        .iter()
        .filter_map(|field| {
            if field.kind != crate::accessibility::form::FieldKind::Text
                || !field.current.trim().is_empty()
                || super::form::off_limits(&field.label, &field.dom_id)
            {
                return None;
            }
            let key = crate::profile_facts::basic_detail_key(&field.label)?;
            let mut values: Vec<&str> = details
                .iter()
                .filter(|detail| detail.label == key)
                .map(|detail| detail.value.as_str())
                .collect();
            values.sort_unstable();
            values.dedup();
            (values.len() == 1).then(|| (field.index, values[0].to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            atomic::{AtomicBool, AtomicUsize},
            Arc,
        },
        time::Instant,
    };
    fn control() -> InferenceRunControl {
        InferenceRunControl {
            cancelled: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + Duration::from_secs(1),
        }
    }
    #[tokio::test]
    async fn configured_success_is_preserved_and_failure_uses_local_without_raw_error() {
        for (remote_ok, expected, calls) in [(true, "remote", 0), (false, "local", 1)] {
            let invoked = AtomicUsize::new(0);
            let result = answer(
                &control(),
                || true,
                || async {
                    if remote_ok {
                        Ok("remote".into())
                    } else {
                        Err("billing URL private UUID".into())
                    }
                },
                || async {
                    invoked.fetch_add(1, Ordering::SeqCst);
                    Ok("local".into())
                },
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(result.raw, expected);
            assert_eq!(result.local, !remote_ok);
            assert_eq!(invoked.load(Ordering::SeqCst), calls);
        }
    }
    #[tokio::test]
    async fn stopped_expired_or_stale_never_dispatches_or_falls_back() {
        for mode in 0..3 {
            let mut c = control();
            if mode == 0 {
                c.cancelled.store(true, Ordering::SeqCst);
            }
            if mode == 1 {
                c.deadline = Instant::now();
            }
            let calls = AtomicUsize::new(0);
            assert!(answer(
                &c,
                || mode != 2,
                || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Err("offline".into())
                },
                || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("local".into())
                },
                |_| {}
            )
            .await
            .is_err());
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
    }
    #[tokio::test]
    async fn cancellation_during_remote_failure_does_not_start_local() {
        let c = control();
        let calls = AtomicUsize::new(0);
        assert!(answer(
            &c,
            || true,
            || async {
                c.cancelled.store(true, Ordering::SeqCst);
                Err("offline".into())
            },
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("local".into())
            },
            |_| {}
        )
        .await
        .is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
    #[tokio::test]
    async fn hanging_remote_expires_without_local_work() {
        let mut c = control();
        c.deadline = Instant::now() + Duration::from_millis(25);
        let calls = AtomicUsize::new(0);
        assert!(answer(
            &c,
            || true,
            || std::future::pending::<Result<String, String>>(),
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("local".into())
            },
            |_| {}
        )
        .await
        .is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn basic_fields_refuse_conflicts_missing_values_and_protected_fields() {
        let fields: Vec<_> = [
            "Full name",
            "Email",
            "First name",
            "Password",
            "Consent",
            "Friend email",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, label)| FieldInfo {
            index,
            label: label.into(),
            kind: crate::accessibility::form::FieldKind::Text,
            dom_id: "".into(),
            current: "".into(),
        })
        .collect();
        let fact = |label: &str, value: &str| Detail {
            label: label.into(),
            value: value.into(),
            source_app: "Notes".into(),
            source_title: "My details".into(),
            seen_at_ms: 1,
        };
        let mut details = vec![
            fact("name", "Sam Example"),
            fact("email", "sam@example.test"),
        ];
        assert_eq!(
            basic_values(&fields, &details),
            vec![(0, "Sam Example".into()), (1, "sam@example.test".into())]
        );
        details.push(fact("email", "other@example.test"));
        assert_eq!(
            basic_values(&fields, &details),
            vec![(0, "Sam Example".into())]
        );
        assert!(basic_values(&fields, &[]).is_empty());
    }
}
