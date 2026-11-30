//! Isolated native pixel ownership experiment. Synthetic pixels, explicit assets,
//! unchanged production context/sampler/prompt. Normal process exit is evidence.
//! Usage: pixel_lifetime_probe MODEL MMPROJ owned|shared load|eval|decode|repeat|production [reloads]
use llama_cpp_2::{
    context::params::LlamaContextParams,
    llama_backend::LlamaBackend,
    llama_batch::LlamaBatch,
    model::{params::LlamaModelParams, LlamaChatMessage, LlamaChatTemplate, LlamaModel, Special},
    mtmd::{mtmd_default_marker, MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText},
    sampling::LlamaSampler,
};
use sha2::{Digest, Sha256};
use std::{io::Cursor, num::NonZeroU32, path::Path, sync::Arc, time::Instant};

#[allow(dead_code)]
#[path = "../src/inference/prompts.rs"]
mod prompts;

type Error = Box<dyn std::error::Error + Send + Sync>;

fn synthetic_png() -> Result<Vec<u8>, Error> {
    let pixels = image::RgbImage::from_fn(224, 224, |x, y| {
        if (32..96).contains(&x) && (48..176).contains(&y) {
            image::Rgb([220, 20, 20])
        } else if (128..192).contains(&x) && (48..176).contains(&y) {
            image::Rgb([20, 40, 220])
        } else {
            image::Rgb([245, 245, 245])
        }
    });
    let mut output = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(pixels).write_to(&mut output, image::ImageOutputFormat::Png)?;
    Ok(output.into_inner())
}

fn rss_kib() -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8(output.stdout).ok()?.trim().parse().ok()
}

#[allow(deprecated)]
fn load_and_release(
    backend: &LlamaBackend,
    model_path: &Path,
    projector: &str,
    stage: &str,
) -> Result<(), Error> {
    let start = Instant::now();
    let model = LlamaModel::load_from_file(backend, model_path, &LlamaModelParams::default())?;
    let template = model
        .chat_template(None)
        .or_else(|_| LlamaChatTemplate::new("chatml"))?;
    {
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(
                fndr_lib::inference::model_config::QWEN_CONTEXT_SIZE * 8,
            ))
            .with_n_batch(512)
            .with_n_ubatch(256);
        let mut context = model.new_context(backend, params)?;
        let mut params = MtmdContextParams::default();
        params.use_gpu = true;
        params.print_timings = false;
        let mtmd = MtmdContext::init_from_file(projector, &model, &params)?;
        if !mtmd.support_vision() {
            return Err("projector has no vision support".into());
        }
        println!(
            "loaded_ms={} rss_kib={:?}",
            start.elapsed().as_millis(),
            rss_kib()
        );
        if stage != "load" {
            let count = if stage == "repeat" { 4 } else { 1 };
            let bytes = synthetic_png()?;
            for round in 0..count {
                context.clear_kv_cache();
                let filename = "synthetic-ownership.png";
                let body = format!(
                    "Imported file name (metadata only, not part of the image): {filename}\n\n\
                     Analyze the **image pixels** and respond with **JSON only** per your instructions."
                );
                let messages = vec![
                    LlamaChatMessage::new("system".into(), prompts::VISION_SYSTEM.into())?,
                    LlamaChatMessage::new(
                        "user".into(),
                        format!("{}\n{body}", mtmd_default_marker()),
                    )?,
                ];
                let formatted = model.apply_chat_template(&template, &messages, true)?;
                let prompt_sha = format!("{:x}", Sha256::digest(formatted.as_bytes()));
                let bitmap = MtmdBitmap::from_buffer(&mtmd, &bytes)?;
                let chunks = mtmd.tokenize(
                    MtmdInputText {
                        text: formatted,
                        add_special: true,
                        parse_special: true,
                    },
                    &[&bitmap],
                )?;
                let started = Instant::now();
                let mut n_past =
                    chunks.eval_chunks(&mtmd, &context, 0, 0, context.n_batch() as i32, true)?;
                let prefill_ms = started.elapsed().as_millis();
                let mut output = String::new();
                let mut count = 0;
                if stage != "eval" && round % 2 == 0 {
                    let mut sampler = LlamaSampler::chain_simple([
                        LlamaSampler::penalties(64, 1.05, 0.0, 0.0),
                        LlamaSampler::greedy(),
                    ]);
                    let mut batch = LlamaBatch::new(context.n_batch().max(512) as usize, 1);
                    for _ in 0..8 {
                        let token = sampler.sample(&context, -1);
                        sampler.accept(token);
                        if model.is_eog_token(token) {
                            break;
                        }
                        output.push_str(
                            &model
                                .token_to_str(token, Special::Plaintext)
                                .unwrap_or_default(),
                        );
                        batch.clear();
                        batch.add(token, n_past, &[0], true)?;
                        context.decode(&mut batch)?;
                        n_past += 1;
                        count += 1;
                    }
                }
                println!("round={round} prefill_ms={prefill_ms} tokens={count} prompt_sha={prompt_sha} output_sha={:x}", Sha256::digest(output.as_bytes()));
                drop(chunks);
                drop(bitmap);
            }
            if MtmdBitmap::from_buffer(&mtmd, b"invalid synthetic image").is_ok() {
                return Err("malformed bitmap unexpectedly accepted".into());
            }
        }
        // The binding does not encode MtmdContext's model dependency. Keep the
        // lexical owner until both native contexts have actually been dropped.
        drop(mtmd);
        drop(context);
    }
    drop(template);
    drop(model);
    println!(
        "released_ms={} rss_kib={:?}",
        start.elapsed().as_millis(),
        rss_kib()
    );
    Ok(())
}

fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() < 5
        || !matches!(args[3].as_str(), "owned" | "shared")
        || !matches!(
            args[4].as_str(),
            "load" | "eval" | "decode" | "repeat" | "production"
        )
    {
        return Err("usage: pixel_lifetime_probe MODEL MMPROJ owned|shared load|eval|decode|repeat|production [reloads]".into());
    }
    let reloads: usize = args
        .get(5)
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(1);
    if !(1..=8).contains(&reloads) {
        return Err("reload count outside 1..8".into());
    }
    if args[4] == "production" {
        let profile = tempfile::tempdir()?;
        let models = profile.path().join("models");
        std::fs::create_dir(&models)?;
        std::os::unix::fs::symlink(
            std::fs::canonicalize(&args[1])?,
            models.join("Qwen3VL-2B-Instruct-Q4_K_M.gguf"),
        )?;
        std::os::unix::fs::symlink(
            std::fs::canonicalize(&args[2])?,
            models.join("mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf"),
        )?;
        let runtime = tokio::runtime::Runtime::new()?;
        let start = Instant::now();
        for round in 0..reloads {
            let result = runtime.block_on(fndr_lib::inference::extract_image_semantics(
                synthetic_png()?,
                "synthetic-ownership.png",
                fndr_lib::inference::ImageImportSource::FilePicker,
                profile.path().to_path_buf(),
            ));
            let rendered = format!("{result:?}");
            println!(
                "production_round={round} parsed_sha={:x} result={rendered} rss_kib={:?}",
                Sha256::digest(rendered.as_bytes()),
                rss_kib()
            );
            result.map_err(std::io::Error::other)?;
        }
        fndr_lib::inference::shutdown_local_models();
        println!(
            "production_returning_normally elapsed_ms={} released_rss_kib={:?}",
            start.elapsed().as_millis(),
            rss_kib()
        );
        return Ok(());
    }
    let backend = if args[3] == "owned" {
        let mut backend = LlamaBackend::init()?;
        backend.void_logs();
        Arc::new(backend)
    } else {
        fndr_lib::inference::get_or_init_backend()?
    };
    for _ in 0..reloads {
        load_and_release(&backend, Path::new(&args[1]), &args[2], &args[4])?;
    }
    drop(backend);
    println!(
        "probe_returning_normally backend={} stage={} reloads={reloads}",
        args[3], args[4]
    );
    Ok(())
}
