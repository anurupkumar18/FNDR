//! A lexical native owner: request buffers, projector, context, model, backend.
//! No native model/context pointer crosses the thread boundary. MTMD prefill is
//! one synchronous native call; cancellation waits for its next safe boundary.
use super::{parse_vision_json, ImageSemanticInsight, MtmdModelFamily};
use crate::{inference::get_or_init_backend, models};
#[allow(deprecated)]
use llama_cpp_2::model::Special;
use llama_cpp_2::{
    context::{params::LlamaContextParams, LlamaContext},
    llama_batch::LlamaBatch,
    model::{params::LlamaModelParams, LlamaChatMessage, LlamaChatTemplate, LlamaModel},
    mtmd::{mtmd_default_marker, MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText},
    sampling::LlamaSampler,
};
use parking_lot::{Condvar, Mutex};
use std::{
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock, Weak,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

type Reply = Result<ImageSemanticInsight, String>;
static SLOT: OnceLock<Mutex<Slot>> = OnceLock::new();
#[derive(Default)]
struct Slot {
    worker: Option<Arc<PixelWorker>>,
    deleting: bool,
}
#[derive(Default)]
struct Ready {
    result: Mutex<Option<Result<(), String>>>,
    changed: Condvar,
}
impl Ready {
    fn publish(&self, value: Result<(), String>) {
        let mut result = self.result.lock();
        if result.is_none() {
            *result = Some(value);
            self.changed.notify_all();
        }
    }
}
struct ReadyOnExit(Arc<Ready>);
impl Drop for ReadyOnExit {
    fn drop(&mut self) {
        self.0
            .publish(Err("Pixel owner stopped during initialization".into()));
    }
}

/// Held by the blocking delete job through file removal, including if its
/// async waiter is dropped. New pixel owners cannot load half-removed files.
pub(crate) struct PixelDeleteGuard {
    active: bool,
}
impl Drop for PixelDeleteGuard {
    fn drop(&mut self) {
        if self.active {
            SLOT.get_or_init(|| Mutex::new(Slot::default()))
                .lock()
                .deleting = false;
        }
    }
}
pub(crate) fn unload_for_delete(path: &Path) -> Result<PixelDeleteGuard, String> {
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if filename != crate::inference::model_config::MULTIMODAL_MODEL_FILENAME
        && !models::QWEN3_VL_2B_MMPROJ_FILENAMES.contains(&filename)
    {
        return Ok(PixelDeleteGuard { active: false });
    }
    let worker = {
        let mut slot = SLOT.get_or_init(|| Mutex::new(Slot::default())).lock();
        if slot.deleting {
            return Err("An image model is already being removed".into());
        }
        slot.deleting = true;
        if slot
            .worker
            .as_ref()
            .is_some_and(|owner| owner.model_path == path || owner.projector_path == path)
        {
            // Close retained clones before making the cached owner unavailable.
            slot.worker.as_ref().unwrap().close();
            slot.worker.take()
        } else {
            None
        }
    };
    let guard = PixelDeleteGuard { active: true };
    if let Some(worker) = worker {
        worker.shutdown();
    }
    Ok(guard)
}
static RESIDENT: AtomicBool = AtomicBool::new(false);
static OWNERS: Mutex<Owners> = Mutex::new(Owners {
    closing: false,
    workers: Vec::new(),
});
struct Owners {
    closing: bool,
    workers: Vec<Weak<PixelWorker>>,
}

pub(crate) struct PixelWorker {
    sender: Mutex<Option<mpsc::SyncSender<Job>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    closed: Arc<AtomicBool>,
    ready: Arc<Ready>,
    model_path: PathBuf,
    projector_path: PathBuf,
    #[cfg(test)]
    busy: Arc<AtomicBool>,
}
struct Job {
    bytes: Vec<u8>,
    filename: String,
    cancelled: Arc<AtomicBool>,
    reply: mpsc::Sender<Reply>,
}

pub(super) fn loaded() -> bool {
    RESIDENT.load(Ordering::SeqCst)
}

// Called alongside the text registry close, before either registry is joined.
pub(crate) fn close_all() -> Vec<Arc<PixelWorker>> {
    let workers = {
        let mut owners = OWNERS.lock();
        owners.closing = true;
        owners
            .workers
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>()
    };
    for worker in &workers {
        worker.close();
    }
    workers
}

impl PixelWorker {
    pub(super) fn instance(app_dir: &Path) -> Result<Arc<Self>, String> {
        let cell = SLOT.get_or_init(|| Mutex::new(Slot::default()));
        let worker = {
            let mut slot = cell.lock();
            if slot.deleting {
                return Err("Image model removal in progress".into());
            }
            if let Some(worker) = slot.worker.as_ref() {
                Arc::clone(worker)
            } else {
                let model = models::resolve_model(Some("qwen3-vl-2b"), Some(app_dir))
                    .ok_or_else(|| "No MTMD model found: install Qwen3-VL-2B".to_string())?;
                models::validate_qwen3_vl_2b_main_gguf_file(&model.path)
                    .map_err(|e| format!("Qwen3-VL-2B main GGUF invalid: {e}"))?;
                let projector =
                    models::resolve_qwen3_vl_2b_mmproj(Some(app_dir)).ok_or_else(|| {
                        format!(
                            "Qwen3-VL-2B model found but mmproj missing. Download one of: {}",
                            models::QWEN3_VL_2B_MMPROJ_FILENAMES.join(", ")
                        )
                    })?;
                let worker = Self::start(model.path, projector)?;
                slot.worker = Some(Arc::clone(&worker));
                worker
            }
        };
        // Model loading and teardown never hold the singleton cache lock.
        if let Err(error) = worker.wait_ready() {
            let mut slot = cell.lock();
            if slot
                .worker
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &worker))
            {
                slot.worker.take();
            }
            drop(slot);
            worker.shutdown();
            return Err(error);
        }
        Ok(worker)
    }

    fn wait_ready(&self) -> Result<(), String> {
        let mut result = self.ready.result.lock();
        while result.is_none() {
            self.ready.changed.wait(&mut result);
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err("Pixel models are shutting down".into());
        }
        result.as_ref().unwrap().clone()
    }

    #[cfg(test)]
    fn new(path: PathBuf, projector: PathBuf) -> Result<Arc<Self>, String> {
        let worker = Self::start(path, projector)?;
        worker.wait_ready()?;
        Ok(worker)
    }

    fn start(path: PathBuf, projector: PathBuf) -> Result<Arc<Self>, String> {
        let (sender, receiver) = mpsc::sync_channel::<Job>(1);
        let ready = Arc::new(Ready::default());
        let owner_ready = Arc::clone(&ready);
        let closed = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&closed);
        #[cfg(test)]
        let busy = Arc::new(AtomicBool::new(false));
        #[cfg(test)]
        let owner_busy = Arc::clone(&busy);
        let worker = Arc::new(Self {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(None),
            closed,
            ready,
            model_path: path.clone(),
            projector_path: projector.clone(),
            #[cfg(test)]
            busy,
        });
        // Registration and thread publication are atomic with global close.
        // Shutdown never needs the singleton slot, which can be waiting for load.
        let mut owners = OWNERS.lock();
        if owners.closing {
            return Err("Pixel models are shutting down".into());
        }
        let owner = thread::Builder::new().name("fndr-pixel-model".into()).spawn(move || {
            let _notify_on_exit = ReadyOnExit(Arc::clone(&owner_ready));
            let run = || -> Result<(), String> {
                check_running(|| stopping.load(Ordering::SeqCst))?;
                let backend = get_or_init_backend().map_err(|e| e.to_string())?;
                let _resident = Resident::new();
                let model = LlamaModel::load_from_file(&backend, &path, &LlamaModelParams::default())
                    .map_err(|e| format!("load MTMD model: {e}"))?;
                check_running(|| stopping.load(Ordering::SeqCst))?;
                let template = model.chat_template(None).or_else(|_| LlamaChatTemplate::new("chatml"))
                    .map_err(|e| e.to_string())?;
                // The owner retains only the capacity required by the latest job.
                // Input tokenization needs model/projector, not a llama context.
                let mut context: Option<LlamaContext<'_>> = None;
                let mut params = MtmdContextParams::default();
                params.use_gpu = true;
                params.print_timings = false;
                let projector_str = projector.to_str().ok_or("mmproj path is not UTF-8")?;
                let mtmd = MtmdContext::init_from_file(projector_str, &model, &params).map_err(|e| {
                    format!("mtmd init: {e}. Main model and projector must come from the same Qwen3-VL-2B repository.")
                })?;
                if !mtmd.support_vision() { return Err("Loaded mmproj does not report vision support.".into()); }
                check_running(|| stopping.load(Ordering::SeqCst))?;
                owner_ready.publish(Ok(()));
                while !stopping.load(Ordering::SeqCst) {
                    let Ok(job) = receiver.recv() else { break; };
                    let stopped = || stopping.load(Ordering::SeqCst) || job.cancelled.load(Ordering::SeqCst);
                    #[cfg(test)]
                    owner_busy.store(true, Ordering::SeqCst);
                    let result = decode(&model, &backend, &template, &mut context, &mtmd, &job.bytes, &job.filename, stopped);
                    if let Some(context) = context.as_mut() { context.clear_kv_cache(); }
                    #[cfg(test)]
                    owner_busy.store(false, Ordering::SeqCst);
                    let _ = job.reply.send(result);
                }
                // MtmdContext's native dependency is not expressed in its Rust type.
                // Both contexts must be destroyed while the model is still owned.
                drop(mtmd);
                if let Some(context) = context.take() {
                    drop(context);
                    #[cfg(test)] context_owner_probe::dropped();
                }
                drop(context);
                drop(template);
                drop(model);
                Ok(())
            };
            if let Err(error) = run() { owner_ready.publish(Err(error)); }
        }).map_err(|e| format!("spawn pixel owner: {e}"))?;
        *worker.thread.lock() = Some(owner);
        owners.workers.retain(|owner| owner.strong_count() > 0);
        owners.workers.push(Arc::downgrade(&worker));
        drop(owners);
        Ok(worker)
    }

    pub(super) fn run(
        &self,
        bytes: Vec<u8>,
        filename: String,
        cancelled: Arc<AtomicBool>,
    ) -> Reply {
        let (reply, response) = mpsc::channel();
        let mut job = Job {
            bytes,
            filename,
            cancelled: Arc::clone(&cancelled),
            reply,
        };
        let sender = self
            .sender
            .lock()
            .clone()
            .ok_or("Pixel models are shutting down")?;
        loop {
            check_running(|| {
                self.closed.load(Ordering::SeqCst) || cancelled.load(Ordering::SeqCst)
            })?;
            match sender.try_send(job) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(returned)) => {
                    job = returned;
                    thread::sleep(Duration::from_millis(2));
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return Err("Pixel owner stopped".into())
                }
            }
        }
        drop(sender);
        // Retain the blocking caller and its admission permit until native work
        // reaches a boundary. Dropping the async waiter does not free capacity.
        response
            .recv()
            .map_err(|_| "Pixel owner stopped".to_string())?
    }
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.sender.lock().take();
    }
    pub(crate) fn shutdown(&self) {
        self.close();
        if let Some(owner) = self.thread.lock().take() {
            if owner.join().is_err() {
                tracing::error!("Pixel owner panicked during shutdown");
            }
        }
    }
}
impl Drop for PixelWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
struct Resident;
impl Resident {
    fn new() -> Self {
        RESIDENT.store(true, Ordering::SeqCst);
        Self
    }
}
impl Drop for Resident {
    fn drop(&mut self) {
        RESIDENT.store(false, Ordering::SeqCst);
    }
}
fn check_running(stopped: impl Fn() -> bool) -> Result<(), String> {
    if stopped() {
        Err("vision_cancelled".into())
    } else {
        Ok(())
    }
}

const PIXEL_CONTEXT_MAX: u32 = 32768;
const PIXEL_OUTPUT_TOKENS: usize = 768;
const PIXEL_CONTEXT_BUFFER: usize = 256;

fn context_plan(tokens: usize, positions: i32) -> (u32, bool) {
    usize::try_from(positions)
        .ok()
        .and_then(|positions| {
            tokens
                .max(positions)
                .checked_add(PIXEL_OUTPUT_TOKENS + PIXEL_CONTEXT_BUFFER)
        })
        .and_then(|required| required.checked_add(511))
        .map(|rounded| (rounded / 512 * 512).max(2048))
        .filter(|capacity| *capacity <= PIXEL_CONTEXT_MAX as usize)
        .map_or((PIXEL_CONTEXT_MAX, false), |capacity| {
            (capacity as u32, true)
        })
}

fn decode<'model>(
    model: &'model LlamaModel,
    backend: &llama_cpp_2::llama_backend::LlamaBackend,
    chat_template: &LlamaChatTemplate,
    context: &mut Option<LlamaContext<'model>>,
    mtmd: &MtmdContext,
    image_bytes: &[u8],
    filename: &str,
    stopped: impl Fn() -> bool,
) -> Result<ImageSemanticInsight, String> {
    check_running(&stopped)?;
    if let Some(context) = context.as_mut() {
        context.clear_kv_cache();
    }

    let marker = mtmd_default_marker();
    let system = crate::inference::prompts::VISION_SYSTEM;
    let user_body = format!(
        "Imported file name (metadata only, not part of the image): {filename}\n\n\
             Analyze the **image pixels** and respond with **JSON only** per your instructions."
    );
    let user_with_media = format!("{marker}\n{user_body}");

    let messages = vec![
        LlamaChatMessage::new("system".to_string(), system.to_string())
            .map_err(|e| e.to_string())?,
        LlamaChatMessage::new("user".to_string(), user_with_media).map_err(|e| e.to_string())?,
    ];
    let formatted = model
        .apply_chat_template(chat_template, &messages, true)
        .map_err(|e| format!("chat template: {e}"))?;

    #[cfg(test)]
    context_owner_probe::prompt(&formatted);
    check_running(&stopped)?;
    let bitmap = MtmdBitmap::from_buffer(mtmd, image_bytes)
        .map_err(|e| format!("image bitmap (pixels): {e}"))?;

    check_running(&stopped)?;
    let chunks = mtmd
        .tokenize(
            MtmdInputText {
                text: formatted,
                add_special: true,
                parse_special: true,
            },
            &[&bitmap],
        )
        .map_err(|e| format!("mtmd tokenize: {e}"))?;

    check_running(&stopped)?;
    let tokens = chunks.total_tokens();
    let positions = chunks.total_positions();
    let (capacity, _reserved) = context_plan(tokens, positions);
    // Near/over-limit inputs retain the old fixed-context attempt and native
    // success/error behavior. Only a fitted dynamic plan promises full headroom.
    #[cfg(test)]
    if !_reserved {
        context_owner_probe::fallback();
    }
    if context
        .as_ref()
        .is_none_or(|current| current.n_ctx() != capacity)
    {
        #[cfg(test)]
        context_owner_probe::boundary(1);
        check_running(&stopped)?;
        // Release old KV allocation before growing or shrinking, never overlap.
        if let Some(previous) = context.take() {
            drop(previous);
            #[cfg(test)]
            context_owner_probe::dropped();
        }
        #[cfg(test)]
        context_owner_probe::before_allocate()?;
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(capacity))
            .with_n_batch(512)
            .with_n_ubatch(256);
        let created = model
            .new_context(backend, params)
            .map_err(|error| format!("llama context: {error}"))?;
        #[cfg(test)]
        context_owner_probe::created(created.n_ctx());
        *context = Some(created);
        #[cfg(test)]
        context_owner_probe::boundary(2);
        // Native construction is synchronous; stop at the first safe boundary.
        check_running(&stopped)?;
    }
    let llama = context.as_mut().ok_or("Pixel context unavailable")?;
    if llama.n_ctx() < capacity {
        return Err("Native pixel context is smaller than required".into());
    }
    #[cfg(test)]
    context_owner_probe::input(tokens, positions, llama.n_ctx());
    #[cfg(test)]
    context_owner_probe::boundary(3);
    check_running(&stopped)?;
    #[cfg(test)]
    context_owner_probe::prefill_started();
    let n_batch = llama.n_batch().max(1) as i32;
    let mut n_past = 0i32;
    n_past = chunks
        .eval_chunks(mtmd, llama, n_past, 0, n_batch, true)
        .map_err(|e| format!("mtmd eval chunks: {e}"))?;

    check_running(&stopped)?;
    let mut sampler = LlamaSampler::chain_simple([
        LlamaSampler::penalties(64, 1.05, 0.0, 0.0),
        LlamaSampler::greedy(),
    ]);

    let max_new = PIXEL_OUTPUT_TOKENS as i32;
    let mut out = String::new();
    let mut batch = LlamaBatch::new(llama.n_batch().max(512) as usize, 1);

    for _ in 0..max_new {
        check_running(&stopped)?;
        let tok = sampler.sample(llama, -1);
        sampler.accept(tok);
        if model.is_eog_token(tok) {
            break;
        }
        #[allow(deprecated)]
        let piece = model
            .token_to_str(tok, Special::Plaintext)
            .unwrap_or_default();
        out.push_str(&piece);

        batch.clear();
        batch
            .add(tok, n_past, &[0], true)
            .map_err(|e| format!("gen batch: {e:?}"))?;
        llama
            .decode(&mut batch)
            .map_err(|e| format!("gen decode: {e}"))?;
        n_past += 1;
    }

    drop(chunks);
    drop(bitmap);

    check_running(&stopped)?;
    parse_vision_json(&out, MtmdModelFamily::Qwen3Vl2B.model_id_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_pixel_cancellation_and_shutdown_release_the_caller() {
        let (sender, receiver) = mpsc::sync_channel::<Job>(1);
        let worker = Arc::new(PixelWorker {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(None),
            closed: Arc::new(AtomicBool::new(false)),
            ready: Arc::new(Ready::default()),
            model_path: PathBuf::new(),
            projector_path: PathBuf::new(),
            busy: Arc::new(AtomicBool::new(false)),
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let caller_worker = Arc::clone(&worker);
        let caller_cancel = Arc::clone(&cancelled);
        let caller =
            thread::spawn(move || caller_worker.run(vec![1], "synthetic".into(), caller_cancel));
        let queued = receiver.recv().unwrap();
        cancelled.store(true, Ordering::SeqCst);
        assert!(queued.cancelled.load(Ordering::SeqCst));
        queued
            .reply
            .send(
                check_running(|| queued.cancelled.load(Ordering::SeqCst))
                    .map(|_| ImageSemanticInsight::default()),
            )
            .unwrap();
        assert_eq!(caller.join().unwrap().unwrap_err(), "vision_cancelled");
        worker.shutdown();
        assert!(worker
            .run(vec![], "closed".into(), Arc::new(AtomicBool::new(false)))
            .is_err());
        assert!(receiver.recv().is_err());
    }

    #[test]
    fn last_pixel_owner_drop_disconnects_and_joins_idle_thread() {
        let (sender, receiver) = mpsc::sync_channel::<Job>(1);
        let exited = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&exited);
        let owner = thread::spawn(move || {
            assert!(receiver.recv().is_err());
            flag.store(true, Ordering::SeqCst);
        });
        let worker = PixelWorker {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(Some(owner)),
            closed: Arc::new(AtomicBool::new(false)),
            ready: Arc::new(Ready::default()),
            model_path: PathBuf::new(),
            projector_path: PathBuf::new(),
            busy: Arc::new(AtomicBool::new(false)),
        };
        drop(worker);
        assert!(exited.load(Ordering::SeqCst));
    }

    // Run this one test in a fresh process: global shutdown is deliberately one-way.
    #[test]
    #[ignore = "requires explicit FNDR_PIXEL_TEST_MODEL and FNDR_PIXEL_TEST_PROJECTOR assets"]
    fn native_pixel_owner_reload_cancel_and_global_shutdown() {
        let model = PathBuf::from(std::env::var("FNDR_PIXEL_TEST_MODEL").unwrap());
        let projector = PathBuf::from(std::env::var("FNDR_PIXEL_TEST_PROJECTOR").unwrap());
        let pixels = image::RgbImage::from_fn(224, 224, |x, y| {
            if (32..96).contains(&x) && (48..176).contains(&y) {
                image::Rgb([220, 20, 20])
            } else if (128..192).contains(&x) && (48..176).contains(&y) {
                image::Rgb([20, 40, 220])
            } else {
                image::Rgb([245, 245, 245])
            }
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(pixels)
            .write_to(&mut png, image::ImageOutputFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let mut previous = None;
        for _ in 0..3 {
            let worker = PixelWorker::new(model.clone(), projector.clone()).unwrap();
            assert!(worker
                .run(
                    b"bad image".to_vec(),
                    "bad".into(),
                    Arc::new(AtomicBool::new(false))
                )
                .unwrap_err()
                .contains("bitmap"));
            let result = worker
                .run(
                    png.clone(),
                    "synthetic-ownership.png".into(),
                    Arc::new(AtomicBool::new(false)),
                )
                .unwrap();
            let result = format!("{result:?}");
            if let Some(expected) = &previous {
                assert_eq!(&result, expected);
            }
            previous = Some(result);
            let cancelled = Arc::new(AtomicBool::new(false));
            let caller = Arc::clone(&worker);
            let cancel_flag = Arc::clone(&cancelled);
            let bytes = png.clone();
            let request = thread::spawn(move || {
                caller.run(bytes, "synthetic-ownership.png".into(), cancel_flag)
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !worker.busy.load(Ordering::SeqCst) {
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            thread::sleep(Duration::from_millis(10));
            cancelled.store(true, Ordering::SeqCst);
            assert_eq!(request.join().unwrap().unwrap_err(), "vision_cancelled");
            worker.shutdown();
            assert!(!loaded());
            assert!(worker
                .run(
                    png.clone(),
                    "closed".into(),
                    Arc::new(AtomicBool::new(false))
                )
                .is_err());
        }
        let profile = tempfile::tempdir().unwrap();
        let assets = profile.path().join("models");
        std::fs::create_dir(&assets).unwrap();
        let main_link = assets.join(crate::inference::model_config::MULTIMODAL_MODEL_FILENAME);
        std::os::unix::fs::symlink(&model, &main_link).unwrap();
        std::os::unix::fs::symlink(
            &projector,
            assets.join("mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf"),
        )
        .unwrap();
        let retained_clone = PixelWorker::instance(profile.path()).unwrap();
        let deleting = unload_for_delete(&main_link).unwrap();
        assert!(!loaded());
        assert!(retained_clone
            .run(
                png.clone(),
                "closed clone".into(),
                Arc::new(AtomicBool::new(false))
            )
            .is_err());
        assert!(PixelWorker::instance(profile.path()).is_err());
        std::fs::remove_file(&main_link).unwrap();
        drop(deleting);
        assert!(PixelWorker::instance(profile.path()).is_err());
        std::os::unix::fs::symlink(&model, &main_link).unwrap();
        let reinstalled = PixelWorker::instance(profile.path()).unwrap();
        assert!(reinstalled
            .run(
                png.clone(),
                "synthetic-ownership.png".into(),
                Arc::new(AtomicBool::new(false))
            )
            .is_ok());
        let deleting = unload_for_delete(&main_link).unwrap();
        drop(deleting);
        drop(reinstalled);
        drop(retained_clone);
        // A globally closed registry must also join a model still initializing.
        let loading_model = model.clone();
        let loading_projector = projector.clone();
        let loading = thread::spawn(move || PixelWorker::new(loading_model, loading_projector));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !loaded() {
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        crate::inference::shutdown_local_models();
        assert!(loading.join().unwrap().is_err());
        assert!(!loaded());
        assert!(PixelWorker::new(model, projector).is_err());
    }
}

#[cfg(test)]
#[path = "pixel_owner_context_probe.rs"]
mod context_owner_probe;

#[cfg(test)]
#[test]
fn pixel_context_capacity_preserves_complete_input_and_output_headroom() {
    assert_eq!(context_plan(395, 353), (2048, true));
    assert_eq!(context_plan(1740, 390), (3072, true));
    assert_eq!(context_plan(4441, 409), (5632, true));
    assert_eq!(context_plan(100, 2500), (3584, true));
    assert_eq!(context_plan(31744, 100), (32768, true));
    // Over-reservation and over-context inputs preserve the fixed control's
    // attempt rather than introduce a new input rejection or truncation.
    for (tokens, positions) in [
        (31745, 100),
        (32001, 100),
        (32769, 100),
        (100, 32769),
        (usize::MAX, 100),
        (100, -1),
    ] {
        assert_eq!(context_plan(tokens, positions), (32768, false));
    }
}
