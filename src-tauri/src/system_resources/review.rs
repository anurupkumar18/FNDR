//! Review-only resource admission. Sampling is demand driven, with at most one
//! outstanding native/filesystem probe; stale or unknown samples defer work.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(5);
const MAX_AGE: Duration = Duration::from_secs(10);
const IDLE_SECONDS: f64 = 60.0;
const RESERVATION_SECONDS: f64 = 60.0;
const CAPACITY_SECONDS: f64 = 120.0;
const REFILL_PER_SECOND: f64 = CAPACITY_SECONDS / 900.0;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub(crate) struct ReviewResources {
    pub external_power: Option<bool>,
    pub low_power: Option<bool>,
    pub thermal_state: Option<i64>,
    pub memory_ok: Option<bool>,
    pub cpu_ok: Option<bool>,
    pub disk_available_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
}

impl ReviewResources {
    fn denial(&self, idle_seconds: f64, foreground: bool, manual: bool) -> Option<&'static str> {
        if foreground {
            return Some("foreground_work");
        }
        if !manual && (!idle_seconds.is_finite() || idle_seconds < IDLE_SECONDS) {
            return Some("user_active");
        }
        if self.low_power != Some(false) {
            return Some("power_saver_or_unknown");
        }
        if self.external_power.is_none() || (!manual && self.external_power != Some(true)) {
            return Some("battery_or_unknown");
        }
        if !matches!(self.thermal_state, Some(0 | 1)) {
            return Some("thermal_or_unknown");
        }
        if self.memory_ok != Some(true) {
            return Some("memory_pressure_or_unknown");
        }
        if self.cpu_ok != Some(true) {
            return Some("cpu_busy_or_unknown");
        }
        match (self.disk_available_bytes, self.disk_total_bytes) {
            (Some(free), Some(total))
                if total > 0 && free >= 2 * 1024 * 1024 * 1024 && free >= total / 20 =>
            {
                None
            }
            _ => Some("disk_space_or_unknown"),
        }
    }
}

#[derive(Default)]
struct SampleCache {
    pending: bool,
    last: Option<(PathBuf, Instant, ReviewResources)>,
}

impl SampleCache {
    fn request(&mut self, path: &Path, now: Instant) -> (Option<ReviewResources>, bool) {
        let same_path = self
            .last
            .as_ref()
            .filter(|(previous, _, _)| previous == path);
        let fresh = same_path
            .filter(|(_, at, _)| now.saturating_duration_since(*at) <= MAX_AGE)
            .map(|(_, _, value)| value.clone());
        let start = !self.pending
            && same_path.is_none_or(|(_, at, _)| now.saturating_duration_since(*at) >= REFRESH);
        if start {
            self.pending = true;
        }
        (fresh, start)
    }
}

static CACHE: OnceLock<Mutex<SampleCache>> = OnceLock::new();
static SAMPLE_READY: tokio::sync::Notify = tokio::sync::Notify::const_new();

async fn prepare_path(path: &Path) {
    let notified = SAMPLE_READY.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if cached_resources(path).is_none() {
        let _ = tokio::time::timeout(Duration::from_millis(250), notified).await;
    }
}

/// A slow worker cadence must await its initial sample, otherwise every tick
/// would see the preceding sample already expired and defer forever.
pub(crate) async fn prepare_review_resources(state: &crate::AppState, manual: bool) {
    #[cfg(test)]
    {
        let _ = (state, manual);
    }
    #[cfg(not(test))]
    {
        use std::sync::atomic::Ordering;
        if state.is_paused.load(Ordering::Relaxed)
            || state.is_incognito.load(Ordering::SeqCst)
            || (!manual && !state.config.read().memory_review_enabled)
            || state.inference.read().is_none()
            || (!manual && crate::capture::any_input_idle_seconds() < IDLE_SECONDS)
        {
            return;
        }
        prepare_path(&state.app_data_dir).await;
    }
}

fn cached_resources(path: &Path) -> Option<ReviewResources> {
    let cache = CACHE.get_or_init(|| Mutex::new(SampleCache::default()));
    let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
    let (fresh, start) = state.request(path, Instant::now());
    if start {
        let path = path.to_path_buf();
        // One OS thread at most, even if statvfs stalls on a broken mount.
        // A timeout never creates another abandoned blocking task.
        if std::thread::Builder::new()
            .name("review-resource-probe".into())
            .spawn(move || {
                let started = Instant::now();
                let snapshot = std::panic::catch_unwind(|| sample(&path)).unwrap_or_default();
                let mut state = CACHE
                    .get()
                    .unwrap()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                state.last = Some((path, started, snapshot));
                state.pending = false;
                drop(state);
                SAMPLE_READY.notify_waiters();
            })
            .is_err()
        {
            state.pending = false;
        }
    }
    fresh
}

/// Cheap while waiting: input activity and model queues are checked live;
/// native pressure signals refresh at most once per five seconds.
pub(crate) fn review_denial(state: &crate::AppState, manual: bool) -> Option<&'static str> {
    if state
        .graph_governor_battery_saver
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return Some("battery_saver");
    }
    #[cfg(test)]
    {
        let _ = (state, manual);
        None
    }
    #[cfg(not(test))]
    {
        let foreground = state
            .inference
            .read()
            .as_ref()
            .is_some_and(|engine| engine.foreground_pending());
        let idle = crate::capture::any_input_idle_seconds();
        if foreground {
            return Some("foreground_work");
        }
        if !manual && (!idle.is_finite() || idle < IDLE_SECONDS) {
            return Some("user_active");
        }
        let Some(snapshot) = cached_resources(&state.app_data_dir) else {
            return Some("resource_sample_pending");
        };
        snapshot.denial(idle, foreground, manual)
    }
}

struct Budget {
    credits: f64,
    updated: Instant,
}

impl Budget {
    fn refill(&mut self, now: Instant) {
        self.credits = (self.credits
            + now.saturating_duration_since(self.updated).as_secs_f64() * REFILL_PER_SECOND)
            .min(CAPACITY_SECONDS);
        self.updated = now;
    }
    fn reserve(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.credits < RESERVATION_SECONDS {
            return false;
        }
        self.credits -= RESERVATION_SECONDS;
        true
    }
    fn settle(&mut self, now: Instant, elapsed: Duration, provider_completed: bool) {
        self.refill(now);
        if !provider_completed {
            return;
        }
        self.credits = (self.credits + RESERVATION_SECONDS - elapsed.as_secs_f64())
            .clamp(0.0, CAPACITY_SECONDS);
    }
}

static BUDGET: OnceLock<Mutex<Budget>> = OnceLock::new();
pub(crate) struct ReviewBudgetPermit {
    started: Instant,
    provider_completed: bool,
}

impl ReviewBudgetPermit {
    pub(crate) fn provider_completed(&mut self) {
        self.provider_completed = true;
    }
}

/// Background admission credits: 120 seconds burst, replenishing 120 seconds
/// per fifteen minutes. Canceled/dropped calls retain their full reservation;
/// native cleanup may continue to its next cancellation boundary after return.
pub(crate) fn reserve_review_budget() -> Option<ReviewBudgetPermit> {
    let now = Instant::now();
    let budget = BUDGET.get_or_init(|| {
        Mutex::new(Budget {
            credits: CAPACITY_SECONDS,
            updated: now,
        })
    });
    budget
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reserve(now)
        .then(|| ReviewBudgetPermit {
            started: now,
            provider_completed: false,
        })
}

impl Drop for ReviewBudgetPermit {
    fn drop(&mut self) {
        // A canceled provider future need not mean native decode has stopped.
        // Refund only a successful, observed provider completion.
        let now = Instant::now();
        BUDGET
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settle(
                now,
                now.saturating_duration_since(self.started),
                self.provider_completed,
            );
    }
}

fn sample(path: &Path) -> ReviewResources {
    #[cfg(target_os = "macos")]
    {
        let process = objc2_foundation::NSProcessInfo::processInfo();
        let memory = crate::telemetry::system_metrics::host_memory_for_admission();
        let mut load = [0.0; 3];
        let cpu_ok = if unsafe { libc::getloadavg(load.as_mut_ptr(), 3) } > 0 {
            std::thread::available_parallelism()
                .ok()
                .map(|cores| load[0] / (cores.get() as f64) < 0.60)
        } else {
            None
        };
        let (disk_available_bytes, disk_total_bytes) = disk_space(path).unzip();
        ReviewResources {
            external_power: external_power(),
            low_power: Some(unsafe { process.isLowPowerModeEnabled() }),
            thermal_state: Some(unsafe { process.thermalState().0 as i64 }),
            memory_ok: (memory.total_bytes > 0).then_some(memory.pressure_label != "high"),
            cpu_ok,
            disk_available_bytes,
            disk_total_bytes,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        ReviewResources::default()
    }
}

#[cfg(target_os = "macos")]
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    Some((
        u64::from(stats.f_bavail).checked_mul(stats.f_frsize)?,
        u64::from(stats.f_blocks).checked_mul(stats.f_frsize)?,
    ))
}

#[cfg(target_os = "macos")]
fn external_power() -> Option<bool> {
    use std::ffi::{c_char, c_void};
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> *const c_void;
        fn IOPSGetProvidingPowerSourceType(snapshot: *const c_void) -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(value: *mut c_void);
        fn CFStringGetCString(
            value: *mut c_void,
            buffer: *mut c_char,
            size: i64,
            encoding: u32,
        ) -> bool;
    }
    unsafe {
        let info = IOPSCopyPowerSourcesInfo();
        if info.is_null() {
            return None;
        }
        let kind = IOPSGetProvidingPowerSourceType(info);
        let mut buffer = [0u8; 64];
        let copied = !kind.is_null()
            && CFStringGetCString(
                kind.cast_mut(),
                buffer.as_mut_ptr().cast(),
                buffer.len() as i64,
                0x08000100,
            );
        CFRelease(info.cast_mut());
        if !copied {
            return None;
        }
        match std::ffi::CStr::from_ptr(buffer.as_ptr().cast()).to_bytes() {
            b"AC Power" => Some(true),
            b"Battery Power" | b"UPS Power" => Some(false),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> ReviewResources {
        ReviewResources {
            external_power: Some(true),
            low_power: Some(false),
            thermal_state: Some(0),
            memory_ok: Some(true),
            cpu_ok: Some(true),
            disk_available_bytes: Some(20 << 30),
            disk_total_bytes: Some(100 << 30),
        }
    }

    #[test]
    fn review_gate_denies_each_pressure_and_user_return() {
        let ready = healthy();
        assert_eq!(ready.denial(60.0, false, false), None);
        assert_eq!(ready.denial(0.0, false, false), Some("user_active"));
        assert_eq!(ready.denial(60.0, true, false), Some("foreground_work"));
        assert_eq!(
            ready.denial(0.0, false, true),
            None,
            "explicit action can run while active"
        );
        let mut variants = vec![];
        let mut value = ready.clone();
        value.external_power = Some(false);
        variants.push(value);
        let mut value = ready.clone();
        value.low_power = Some(true);
        variants.push(value);
        let mut value = ready.clone();
        value.thermal_state = Some(2);
        variants.push(value);
        let mut value = ready.clone();
        value.memory_ok = Some(false);
        variants.push(value);
        let mut value = ready.clone();
        value.cpu_ok = Some(false);
        variants.push(value);
        let mut value = ready.clone();
        value.disk_available_bytes = Some(1 << 30);
        variants.push(value);
        variants.push(ReviewResources::default());
        for value in variants {
            assert!(value.denial(600.0, false, false).is_some(), "{value:?}");
        }
    }

    #[test]
    fn blocked_sampler_cannot_accumulate_tasks_and_stale_samples_deny() {
        let now = Instant::now();
        let path = Path::new("/synthetic");
        let mut cache = SampleCache::default();
        assert!(cache.request(path, now).1);
        for offset in 0..1000 {
            let (sample, start) = cache.request(path, now + Duration::from_secs(offset));
            assert!(!start);
            assert!(sample.is_none());
        }
        cache.pending = false;
        cache.last = Some((path.to_path_buf(), now, healthy()));
        assert!(cache
            .request(path, now + Duration::from_secs(4))
            .0
            .is_some());
        let (sample, start) = cache.request(path, now + Duration::from_secs(11));
        assert!(sample.is_none());
        assert!(start);
        assert!(cache.request(Path::new("/other"), now).0.is_none());
    }

    #[test]
    fn review_budget_reserves_before_work_and_refunds_unused_time() {
        let start = Instant::now();
        let mut budget = Budget {
            credits: CAPACITY_SECONDS,
            updated: start,
        };
        assert!(budget.reserve(start));
        assert!(budget.reserve(start));
        assert!(!budget.reserve(start));
        budget.settle(start, Duration::ZERO, true);
        assert!(budget.reserve(start));
        assert!(!budget.reserve(start));
        assert!(budget.reserve(start + Duration::from_secs(450)));
        assert!(!budget.reserve(start + Duration::from_secs(450)));
    }

    #[test]
    fn review_budget_cancel_keeps_reservation_until_normal_refill() {
        let start = Instant::now();
        let mut budget = Budget {
            credits: CAPACITY_SECONDS,
            updated: start,
        };
        assert!(budget.reserve(start));
        assert!(budget.reserve(start));
        budget.settle(
            start + Duration::from_secs(1),
            Duration::from_secs(1),
            false,
        );
        assert!(!budget.reserve(start + Duration::from_secs(1)));
        assert!(budget.reserve(start + Duration::from_secs(450)));
    }

    #[test]
    #[ignore = "read-only native host cost probe; run explicitly"]
    fn native_review_resource_probe_cost() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(prepare_path(dir.path()));
        assert!(
            cached_resources(dir.path()).is_some(),
            "cold-cache preparation completes"
        );
        let mut times = Vec::new();
        for _ in 0..100 {
            let started = Instant::now();
            let snapshot = sample(dir.path());
            times.push(started.elapsed().as_micros());
            assert!(snapshot.disk_total_bytes.is_some());
        }
        times.sort_unstable();
        eprintln!(
            "resource probe 100 samples: p50={}us p95={}us max={}us",
            times[49], times[94], times[99]
        );
    }
}
