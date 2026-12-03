//! Native model, template and context have one lexical owner.
use super::{
    inference_should_stop, prepare_prompt_tokens, InferenceRunControl, PromptParts, TokenUsage,
};
#[allow(deprecated)]
use llama_cpp_2::model::Special;
use llama_cpp_2::{
    context::{params::LlamaContextParams, LlamaContext},
    llama_backend::LlamaBackend,
    llama_batch::LlamaBatch,
    model::{params::LlamaModelParams, AddBos, LlamaChatMessage, LlamaChatTemplate, LlamaModel},
    sampling::LlamaSampler,
};
use parking_lot::Mutex;
use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc, Arc, Weak,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
type Error = Box<dyn std::error::Error + Send + Sync>;
const QUEUED: u8 = 0;
const RUNNING: u8 = 1;
const CANCELLED: u8 = 2;
static OWNERS: Mutex<Owners> = Mutex::new(Owners {
    closing: false,
    workers: Vec::new(),
});
struct Owners {
    closing: bool,
    workers: Vec<Weak<LocalWorker>>,
}

pub(super) fn shutdown_all() {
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
    // Close both registries before waiting for either native owner. A pixel
    // initialization in progress is registered before it allocates native state.
    let pixels = super::image_semantics::pixel_worker::close_all();
    for worker in workers {
        worker.shutdown();
    }
    for worker in pixels {
        worker.shutdown();
    }
}
pub(super) struct LocalWorker {
    sender: Mutex<Option<mpsc::SyncSender<Job>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    closed: Arc<AtomicBool>,
    #[cfg(test)]
    busy: Arc<AtomicBool>,
}
enum Job {
    Complete {
        prompt: String,
        max_tokens: i32,
        task: String,
        control: Option<InferenceRunControl>,
        state: Arc<AtomicU8>,
        reply: mpsc::Sender<(String, TokenUsage)>,
    },
    #[cfg(test)]
    Hold {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    },
}
impl LocalWorker {
    pub(super) fn new(
        backend: Arc<LlamaBackend>,
        path: PathBuf,
        params: LlamaContextParams,
    ) -> Result<Arc<Self>, Error> {
        let (sender, receiver) = mpsc::sync_channel(1);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let closed = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&closed);
        #[cfg(test)]
        let busy = Arc::new(AtomicBool::new(false));
        #[cfg(test)]
        let worker_busy = Arc::clone(&busy);
        let worker = Arc::new(Self {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(None),
            closed,
            #[cfg(test)]
            busy,
        });
        // Register loading owners before their native thread can allocate model
        // buffers. Orderly exit joins initialization as well as live generation.
        let mut owners = OWNERS.lock();
        if owners.closing {
            return Err("Local models are shutting down".into());
        }
        let thread = thread::Builder::new()
            .name("fndr-text-model".into())
            .spawn(move || {
                let run = || -> Result<(), Error> {
                    if stopping.load(Ordering::SeqCst) {
                        return Err("Local models are shutting down".into());
                    }
                    let model =
                        LlamaModel::load_from_file(&backend, &path, &LlamaModelParams::default())?;
                    if stopping.load(Ordering::SeqCst) {
                        return Err("Local models are shutting down".into());
                    }
                    let template = model
                        .chat_template(None)
                        .or_else(|_| LlamaChatTemplate::new("chatml"))?;
                    let mut context = model.new_context(&backend, params)?;
                    let _ = ready_tx.send(Ok::<(), String>(()));
                    while !stopping.load(Ordering::SeqCst) {
                        let job = match receiver.recv() {
                            Ok(job) => job,
                            Err(_) => break,
                        };
                        match job {
                            Job::Complete {
                                prompt,
                                max_tokens,
                                task,
                                control,
                                state,
                                reply,
                            } => {
                                if state
                                    .compare_exchange(
                                        QUEUED,
                                        RUNNING,
                                        Ordering::SeqCst,
                                        Ordering::SeqCst,
                                    )
                                    .is_err()
                                {
                                    let _ = reply.send((String::new(), TokenUsage::default()));
                                    continue;
                                }
                                let stopped = || {
                                    stopping.load(Ordering::SeqCst)
                                        || inference_should_stop(control.as_ref())
                                };
                                let mut usage = TokenUsage::default();
                                let output = if stopped() {
                                    String::new()
                                } else {
                                    match local_prompt(&model, &template, &prompt) {
                                        Ok(prompt) => decode(
                                            &model,
                                            &mut context,
                                            &prompt,
                                            max_tokens,
                                            &mut usage,
                                            &task,
                                            stopped,
                                        ),
                                        Err(error) => {
                                            tracing::warn!(error, "Local prompt formatting failed");
                                            String::new()
                                        }
                                    }
                                };
                                let _ = reply.send((output, usage));
                            }
                            #[cfg(test)]
                            Job::Hold { entered, release } => {
                                worker_busy.store(true, Ordering::SeqCst);
                                let _ = entered.send(());
                                let _ = release.recv();
                                worker_busy.store(false, Ordering::SeqCst);
                            }
                        }
                    }
                    drop(context);
                    drop(model);
                    Ok(())
                };
                if let Err(error) = run() {
                    let _ = ready_tx.send(Err(error.to_string()));
                }
            })?;
        *worker.thread.lock() = Some(thread);
        owners.workers.retain(|owner| owner.strong_count() > 0);
        owners.workers.push(Arc::downgrade(&worker));
        drop(owners);
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(worker),
            result => {
                worker.shutdown();
                Err(match result {
                    Ok(Err(error)) => error,
                    _ => "Native model owner exited during initialization".into(),
                }
                .into())
            }
        }
    }
    pub(super) fn complete(
        &self,
        prompt: &str,
        max_tokens: i32,
        control: Option<&InferenceRunControl>,
        task: &str,
    ) -> (String, TokenUsage) {
        let (reply, receive) = mpsc::channel();
        let state = Arc::new(AtomicU8::new(QUEUED));
        let mut job = Job::Complete {
            prompt: prompt.into(),
            max_tokens,
            task: task.into(),
            control: control.cloned(),
            state: Arc::clone(&state),
            reply,
        };
        let Some(sender) = self.sender.lock().clone() else {
            return (String::new(), TokenUsage::default());
        };
        loop {
            if self.closed.load(Ordering::SeqCst) || inference_should_stop(control) {
                return (String::new(), TokenUsage::default());
            }
            match sender.try_send(job) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(returned)) => {
                    job = returned;
                    thread::sleep(Duration::from_millis(2));
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return (String::new(), TokenUsage::default())
                }
            }
        }
        drop(sender);
        loop {
            match receive.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return (String::new(), TokenUsage::default())
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Cancel before the owner starts. Active work retains its caller
                    // through the current decode boundary and returns actual usage.
                    if (self.closed.load(Ordering::SeqCst) || inference_should_stop(control))
                        && state
                            .compare_exchange(QUEUED, CANCELLED, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                    {
                        return (String::new(), TokenUsage::default());
                    }
                }
            }
        }
    }
    pub(super) fn shutdown(&self) {
        self.close();
        let mut thread = self.thread.lock();
        if let Some(owner) = thread.take() {
            if owner.join().is_err() {
                tracing::error!("Native model owner panicked during shutdown");
            }
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.sender.lock().take();
    }
    #[cfg(test)]
    pub(super) fn hold_for_test(&self) -> TestHold {
        let (entered, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        self.sender
            .lock()
            .as_ref()
            .unwrap()
            .send(Job::Hold {
                entered,
                release: wait,
            })
            .unwrap();
        ready.recv().unwrap();
        TestHold {
            release: Some(release),
            busy: Arc::clone(&self.busy),
        }
    }
}
impl Drop for LocalWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}
#[cfg(test)]
pub(super) struct TestHold {
    release: Option<mpsc::Sender<()>>,
    busy: Arc<AtomicBool>,
}
#[cfg(test)]
impl TestHold {
    pub(super) fn is_active(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
}
#[cfg(test)]
impl Drop for TestHold {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}
fn local_prompt(
    model: &LlamaModel,
    template: &LlamaChatTemplate,
    prompt: &str,
) -> Result<String, String> {
    let Ok(parts) = serde_json::from_str::<PromptParts>(prompt) else {
        return Ok(prompt.into());
    };
    let messages = [
        LlamaChatMessage::new("system".into(), parts.system).map_err(|error| error.to_string())?,
        LlamaChatMessage::new("user".into(), parts.user).map_err(|error| error.to_string())?,
    ];
    model
        .apply_chat_template(template, &messages, true)
        .map_err(|error| error.to_string())
}
struct KvCacheClearGuard<'guard, 'model> {
    context: &'guard mut LlamaContext<'model>,
}
impl<'guard, 'model> KvCacheClearGuard<'guard, 'model> {
    fn new(context: &'guard mut LlamaContext<'model>) -> Self {
        context.clear_kv_cache();
        Self { context }
    }
}
impl<'model> Deref for KvCacheClearGuard<'_, 'model> {
    type Target = LlamaContext<'model>;
    fn deref(&self) -> &Self::Target {
        self.context
    }
}
impl DerefMut for KvCacheClearGuard<'_, '_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.context
    }
}
impl Drop for KvCacheClearGuard<'_, '_> {
    fn drop(&mut self) {
        self.context.clear_kv_cache();
    }
}
fn decode(
    model: &LlamaModel,
    context: &mut LlamaContext<'_>,
    prompt: &str,
    max_tokens: i32,
    usage: &mut TokenUsage,
    task: &str,
    stopped: impl Fn() -> bool,
) -> String {
    let t0 = Instant::now();
    if stopped() {
        return String::new();
    }
    let mut ctx = KvCacheClearGuard::new(context);
    let n_batch = ctx.n_batch().max(1) as usize;
    let n_ctx = ctx.n_ctx() as usize;

    let mut tokens_list = match model.str_to_token(prompt, AddBos::Never) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("Tokenization failed: {}", e);
            return "AI Error: Tokenization failed.".to_string();
        }
    };

    if tokens_list.is_empty() {
        tracing::error!("Tokenization produced empty output");
        return String::new();
    }

    usage.prompt_tokens = 0;
    if !prepare_prompt_tokens(&mut tokens_list, n_ctx, max_tokens, task) {
        return String::new();
    }

    let prompt_len = tokens_list.len();
    // llama.cpp asserts n_tokens_all <= n_batch for each decode; chunk the prefill.
    let mut batch = LlamaBatch::new(n_batch, 1);
    let mut offset = 0usize;
    while offset < prompt_len {
        if stopped() {
            return String::new();
        }
        let end = (offset + n_batch).min(prompt_len);
        batch.clear();
        for pos in offset..end {
            let logits = pos == prompt_len - 1;
            if let Err(e) = batch.add(tokens_list[pos], pos as i32, &[0], logits) {
                tracing::error!("Batch add failed during prefill: {:?}", e);
                return "AI Error: LLM batch setup failed.".to_string();
            }
        }
        if let Err(e) = ctx.decode(&mut batch) {
            tracing::error!("Decode failed: {}", e);
            return "AI Error: LLM Decode failed.".to_string();
        }
        offset = end;
        usage.prompt_tokens = end as u32;
    }

    // Proper sampler chain: repetition penalty + greedy.
    //
    // - Penalties: last-64 window, repeat=1.1, freq=0.0, presence=0.0.
    //   This kills the "summary summary summary" loops that pure-argmax
    //   greedy was prone to on smaller models.
    // - Greedy: deterministic argmax over the post-penalty distribution.
    //   Keeps behavior close to the previous implementation for summarization
    //   and JSON-extraction paths (which want determinism).
    //
    // If temperature/top-p sampling is ever wanted per-call, expose it via
    // an argument; for now all callers want deterministic output.
    let mut sampler = LlamaSampler::chain_simple([
        LlamaSampler::penalties(64, 1.1, 0.0, 0.0),
        LlamaSampler::greedy(),
    ]);

    let mut result = String::new();
    let mut n_cur = tokens_list.len() as i32;

    for _ in 0..max_tokens {
        if stopped() {
            return String::new();
        }
        let token = sampler.sample(&ctx, -1);
        sampler.accept(token);

        if model.is_eog_token(token) {
            break;
        }

        #[allow(deprecated)]
        let piece = model
            .token_to_str(token, Special::Plaintext)
            .unwrap_or_default();
        result.push_str(&piece);
        usage.output_tokens += 1;

        batch.clear();
        let _ = batch.add(token, n_cur, &[0], true);
        if let Err(e) = ctx.decode(&mut batch) {
            tracing::error!("Incremental decode failed: {}", e);
            break;
        }
        n_cur += 1;
    }

    // Completion text may contain screen OCR or other private local data.
    tracing::debug!(
        "Completion finished ({} tokens, {} chars)",
        n_cur - tokens_list.len() as i32,
        result.trim().chars().count()
    );
    crate::telemetry::runtime_metrics::record_ms(
        "llm.complete_ms",
        t0.elapsed().as_millis() as u64,
    );
    result.trim().to_string()
}
