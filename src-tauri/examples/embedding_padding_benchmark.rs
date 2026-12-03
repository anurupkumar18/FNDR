//! Paired real-MiniLM padding experiment, using committed synthetic text only.
//! Usage: cargo run --example embedding_padding_benchmark -- <model-dir> [out.json] [repeats]
//! Timings include tokenization, tensors, inference and masked mean pooling.
//! Both arms share one session; order alternates, with untimed warmups first.

use ndarray::Array2;
use ort::session::Session;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

type Error = Box<dyn std::error::Error>;

struct Sample {
    id: String,
    kind: &'static str,
    texts: Vec<String>,
}

fn samples() -> Result<Vec<Sample>, Error> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/demo");
    let mut samples = Vec::new();
    for persona in ["knowledge-worker", "office-pm", "software-engineer"] {
        let queries: Vec<Value> = serde_json::from_slice(&std::fs::read(
            root.join(format!("{persona}-queries.json")),
        )?)?;
        for (index, query) in queries.iter().enumerate() {
            samples.push(Sample {
                id: format!("{persona}-query-{index}"),
                kind: "query",
                texts: vec![query["query"].as_str().ok_or("query text missing")?.into()],
            });
        }
        let documents: Vec<Value> =
            serde_json::from_slice(&std::fs::read(root.join(format!("{persona}-week.json")))?)?;
        // Raw fixture text is deliberately separate from the app's canonical
        // embedding-document composer; this experiment tests numerical parity.
        for document in documents {
            if document["low_signal"].as_bool().unwrap_or(false) {
                continue;
            }
            samples.push(Sample {
                id: document["id"].as_str().ok_or("document id missing")?.into(),
                kind: "document",
                texts: vec![format!(
                    "{}\n{}",
                    document["window_title"].as_str().unwrap_or_default(),
                    document["ocr_text"]
                        .as_str()
                        .ok_or("document text missing")?
                )],
            });
        }
    }
    samples.push(Sample {
        id: "mixed-length-batch".into(),
        kind: "batch",
        texts: vec![
            "Find release notes".into(),
            "The release checkpoint retained migration notes and rollback evidence. ".repeat(40),
            "".into(),
            "Café migration notes 日本語".into(),
        ],
    });
    Ok(samples)
}

fn sha256(path: &Path) -> Result<String, Error> {
    let result = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()?;
    if !result.status.success() {
        return Err("shasum failed".into());
    }
    Ok(String::from_utf8(result.stdout)?
        .split_whitespace()
        .next()
        .ok_or("empty digest")?
        .into())
}

fn infer(
    session: &mut Session,
    tokenizer: &tokenizers::Tokenizer,
    texts: &[String],
    trim: bool,
) -> Result<(Vec<Vec<f32>>, usize), Error> {
    let encodings = tokenizer
        .encode_batch(texts.to_vec(), true)
        .map_err(|error| error.to_string())?;
    let length = encodings
        .iter()
        .map(|encoding| {
            if trim {
                encoding
                    .get_attention_mask()
                    .iter()
                    .rposition(|mask| *mask != 0)
                    .map_or(0, |index| index + 1)
            } else {
                encoding.get_ids().len()
            }
        })
        .max()
        .unwrap_or(0)
        .min(512);
    if length == 0 {
        return Ok((vec![vec![0.0; 384]; texts.len()], 0));
    }
    let mut ids = Array2::<i64>::zeros((texts.len(), length));
    let mut mask = Array2::<i64>::zeros((texts.len(), length));
    let types = Array2::<i64>::zeros((texts.len(), length));
    for (row, encoding) in encodings.iter().enumerate() {
        for column in 0..encoding.len().min(length) {
            ids[[row, column]] = encoding.get_ids()[column] as i64;
            mask[[row, column]] = encoding.get_attention_mask()[column] as i64;
        }
    }
    let types_required = session
        .inputs()
        .iter()
        .any(|input| input.name() == "token_type_ids");
    let mut inputs = ort::inputs![
        "input_ids" => ort::value::Tensor::from_array(ids)?,
        "attention_mask" => ort::value::Tensor::from_array(mask.clone())?,
    ];
    if types_required {
        inputs.push((
            Cow::from("token_type_ids"),
            ort::value::Tensor::from_array(types)?.into(),
        ));
    }
    let outputs = session.run(inputs)?;
    let output = outputs
        .get("last_hidden_state")
        .or_else(|| outputs.get("token_embeddings"))
        .ok_or("MiniLM token output missing")?;
    let (shape, data) = output.try_extract_tensor::<f32>()?;
    if shape.as_ref() != [texts.len() as i64, length as i64, 384] {
        return Err(format!("unexpected MiniLM output shape {shape:?}").into());
    }
    let mut vectors = Vec::with_capacity(texts.len());
    for row in 0..texts.len() {
        let mut vector = vec![0.0_f32; 384];
        let mut count = 0_usize;
        for column in 0..length {
            if mask[[row, column]] == 0 {
                continue;
            }
            count += 1;
            let offset = (row * length + column) * 384;
            for (index, value) in vector.iter_mut().enumerate() {
                *value += data[offset + index];
            }
        }
        if count > 0 {
            for value in &mut vector {
                *value /= count as f32;
            }
        }
        let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
        if norm > 0.0 {
            for value in &mut vector {
                *value /= norm;
            }
        }
        vectors.push(vector);
    }
    Ok((vectors, length))
}

fn percentile(values: &[f64], fraction: f64) -> f64 {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    values[((values.len() as f64 * fraction).ceil() as usize).saturating_sub(1)]
}

fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() || args.len() > 3 {
        return Err("usage: embedding_padding_benchmark <model-dir> [out.json] [repeats]".into());
    }
    let directory = PathBuf::from(&args[0]);
    let repeats: usize = args
        .get(2)
        .map(|value| value.to_string_lossy().parse())
        .transpose()?
        .unwrap_or(3);
    if repeats == 0 || repeats > 100 {
        return Err("repeats must be between 1 and 100".into());
    }
    let model = directory.join("all-MiniLM-L6-v2.onnx");
    let tokenizer_path = directory.join("tokenizer.json");
    let model_sha = sha256(&model)?;
    let tokenizer_sha = sha256(&tokenizer_path)?;
    let tokenizer =
        tokenizers::Tokenizer::from_file(&tokenizer_path).map_err(|error| error.to_string())?;
    let mut session = Session::builder()?.commit_from_file(&model)?;
    let samples = samples()?;
    for trim in [false, true, true, false] {
        infer(&mut session, &tokenizer, &samples[0].texts, trim)?;
    }
    let mut rows = Vec::new();
    let mut global_max_abs = 0.0_f32;
    let mut global_min_cosine = 1.0_f64;
    let mut baseline_ms = Vec::new();
    let mut trimmed_ms = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut lengths = [0, 0];
        let mut max_abs = 0.0_f32;
        let mut min_cosine = 1.0_f64;
        for repeat in 0..repeats {
            let order = if (index + repeat) % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            };
            let mut vectors = [Vec::new(), Vec::new()];
            for trim in order {
                let started = Instant::now();
                let (result, length) = infer(&mut session, &tokenizer, &sample.texts, trim)?;
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                lengths[usize::from(trim)] = length;
                vectors[usize::from(trim)] = result;
                if trim {
                    after.push(elapsed);
                } else {
                    before.push(elapsed);
                }
            }
            for (left, right) in vectors[0].iter().zip(&vectors[1]) {
                let mut dot = 0.0_f64;
                let mut left_norm = 0.0_f64;
                let mut right_norm = 0.0_f64;
                for (&a, &b) in left.iter().zip(right) {
                    max_abs = max_abs.max((a - b).abs());
                    dot += f64::from(a) * f64::from(b);
                    left_norm += f64::from(a).powi(2);
                    right_norm += f64::from(b).powi(2);
                }
                let cosine = dot / (left_norm * right_norm).sqrt();
                if !cosine.is_finite() {
                    return Err("nonfinite embedding cosine".into());
                }
                min_cosine = min_cosine.min(cosine);
            }
        }
        global_max_abs = global_max_abs.max(max_abs);
        global_min_cosine = global_min_cosine.min(min_cosine);
        baseline_ms.extend(&before);
        trimmed_ms.extend(&after);
        rows.push(json!({
            "id": sample.id, "kind": sample.kind, "batch_size": sample.texts.len(),
            "baseline_sequence_length": lengths[0], "trimmed_sequence_length": lengths[1],
            "baseline_ms": before, "trimmed_ms": after,
            "max_absolute_component_error": max_abs, "min_cosine": min_cosine,
        }));
    }
    let parity_pass = global_max_abs <= 1e-5 && global_min_cosine >= 0.999999;
    let report = json!({
        "schema_version": 1, "samples": samples.len(), "repeats": repeats,
        "model_sha256": model_sha, "tokenizer_sha256": tokenizer_sha,
        "scope": "Paired same-session CPU ONNX; committed synthetic text; no memory store or cache; not end-to-end retrieval",
        "timing_includes": "tokenization, tensor construction, ONNX execution, masked mean pooling, normalization",
        "parity_pass": parity_pass,
        "max_absolute_component_error": global_max_abs, "min_cosine": global_min_cosine,
        "baseline_ms": {"p50": percentile(&baseline_ms, 0.5), "p95": percentile(&baseline_ms, 0.95), "total": baseline_ms.iter().sum::<f64>()},
        "trimmed_ms": {"p50": percentile(&trimmed_ms, 0.5), "p95": percentile(&trimmed_ms, 0.95), "total": trimmed_ms.iter().sum::<f64>()},
        "rows": rows,
    });
    let output = serde_json::to_string_pretty(&report)? + "\n";
    if let Some(path) = args.get(1) {
        std::fs::write(path, &output)?;
    }
    println!("{output}");
    if !parity_pass {
        return Err("padding parity failed".into());
    }
    Ok(())
}
