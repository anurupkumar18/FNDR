//! Isolate native teardown with real weights and synthetic prompts.
//! Every stage returns normally; the process exit status is part of the result.
//! Usage: model_lifetime_probe MODEL owned|shared model|decode|repeat [reloads]
use llama_cpp_2::{
    context::params::LlamaContextParams,
    llama_backend::LlamaBackend,
    llama_batch::LlamaBatch,
    model::{params::LlamaModelParams, AddBos, LlamaModel},
    sampling::LlamaSampler,
};
use std::{num::NonZeroU32, path::Path, sync::Arc, time::Instant};

type Error = Box<dyn std::error::Error + Send + Sync>;

fn load_and_release(backend: &LlamaBackend, path: &Path, stage: &str) -> Result<(), Error> {
    let start = Instant::now();
    let model = LlamaModel::load_from_file(backend, path, &LlamaModelParams::default())?;
    println!("model_loaded_ms={}", start.elapsed().as_millis());
    if stage != "model" {
        let count = if stage == "repeat" { 8 } else { 1 };
        for round in 0..count {
            let params = LlamaContextParams::default()
                .with_n_ctx(NonZeroU32::new(4096))
                .with_n_batch(512)
                .with_n_ubatch(256);
            let mut context = model.new_context(backend, params)?;
            let tokens =
                model.str_to_token("The synthetic release test result is", AddBos::Never)?;
            if tokens.is_empty() {
                return Err("empty synthetic prompt".into());
            }
            let mut batch = LlamaBatch::new(512, 1);
            for (position, token) in tokens.iter().enumerate() {
                batch.add(*token, position as i32, &[0], position == tokens.len() - 1)?;
            }
            context.decode(&mut batch)?;
            let mut sampler = LlamaSampler::chain_simple([
                LlamaSampler::penalties(64, 1.1, 0.0, 0.0),
                LlamaSampler::greedy(),
            ]);
            let mut decoded = 0;
            // Odd rounds simulate cancellation after prefill. Each next round uses
            // a newly owned context, so no old KV state can cross the boundary.
            if round % 2 == 0 {
                for position in tokens.len()..tokens.len() + 8 {
                    let token = sampler.sample(&context, -1);
                    sampler.accept(token);
                    if model.is_eog_token(token) {
                        break;
                    }
                    batch.clear();
                    batch.add(token, position as i32, &[0], true)?;
                    context.decode(&mut batch)?;
                    decoded += 1;
                }
            }
            drop(sampler);
            drop(batch);
            drop(context);
            println!("context_released round={round} generated_tokens={decoded}");
        }
    }
    drop(model);
    println!("model_released");
    Ok(())
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4
        || !matches!(args[2].as_str(), "owned" | "shared")
        || !matches!(args[3].as_str(), "model" | "decode" | "repeat")
    {
        return Err(
            "usage: model_lifetime_probe MODEL owned|shared model|decode|repeat [reloads]".into(),
        );
    }
    let reloads: usize = args.get(4).map(|s| s.parse()).transpose()?.unwrap_or(1);
    if !(1..=16).contains(&reloads) {
        return Err("reloads must be between 1 and 16".into());
    }
    let backend = if args[2] == "owned" {
        let mut backend = LlamaBackend::init()?;
        backend.void_logs();
        Arc::new(backend)
    } else {
        fndr_lib::inference::get_or_init_backend()?
    };
    for _ in 0..reloads {
        load_and_release(&backend, Path::new(&args[1]), &args[3])?;
    }
    drop(backend);
    println!(
        "probe_returning_normally backend={} stage={} reloads={reloads}",
        args[2], args[3]
    );
    Ok(())
}
