//! Exercise production ownership with synthetic inputs and a disposable profile.
//! Usage: production_lifetime_probe MODELS_DIRECTORY reload|shutdown
//! A normal process exit is required in addition to the printed checks.
use fndr_lib::inference::{foundation, shutdown_local_models, InferenceEngine};
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command, time::Instant};

type Error = Box<dyn std::error::Error + Send + Sync>;

fn rss_kib() -> Result<i64, Error> {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()?;
    if !output.status.success() {
        return Err("Could not measure this process's RSS".into());
    }
    Ok(std::str::from_utf8(&output.stdout)?.trim().parse()?)
}

async fn engine(profile: &Path) -> Result<InferenceEngine, Error> {
    InferenceEngine::new(Some(profile.into()), Some("qwen3-vl-2b".into())).await
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 || !matches!(args[2].as_str(), "reload" | "shutdown") {
        return Err("usage: production_lifetime_probe MODELS_DIRECTORY reload|shutdown".into());
    }
    let profile = tempfile::tempdir()?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(Path::new(&args[1]), profile.path().join("models"))?;
    foundation::write_setting(profile.path(), false)?;
    if args[2] == "reload" {
        let mut expected = None;
        let mut after = Vec::new();
        for cycle in 0..8 {
            let started = Instant::now();
            let model = engine(profile.path()).await?;
            let clone = model.clone();
            let output = model.judge("Return the single integer 1.").await;
            if output.trim().is_empty() {
                return Err("Production model generated no tokens".into());
            }
            if let Some(expected) = &expected {
                assert_eq!(&output, expected, "Identical requests changed after reload");
            } else {
                expected = Some(output.clone());
            }
            let loaded = rss_kib()?;
            // A live clone must also become closed by explicit shutdown.
            let shutdown_started = Instant::now();
            model.shutdown();
            let shutdown_ms = shutdown_started.elapsed().as_millis();
            assert!(clone.judge("Return the single integer 2.").await.is_empty());
            drop(model);
            drop(clone);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let released = rss_kib()?;
            after.push(released);
            println!(
                "cycle={cycle} loaded_rss_kib={loaded} released_rss_kib={released} shutdown_ms={shutdown_ms} cycle_ms={} output_sha256={:x}",
                started.elapsed().as_millis(), Sha256::digest(output.as_bytes())
            );
        }
        // Predeclared resource guard: repeated unload after warmup may retain
        // allocator caches, but may not grow by another model's residency.
        let growth = after[7] - after[2];
        println!("warm_released_rss_growth_kib={growth} allowance_kib=131072");
        assert!(
            growth <= 131_072,
            "Released residency grew by over128MiB after warmup"
        );
    } else {
        let old = engine(profile.path()).await?;
        let current = engine(profile.path()).await?;
        assert!(!old.judge("Return the single integer 1.").await.is_empty());
        assert!(!current
            .judge("Return the single integer 1.")
            .await
            .is_empty());
        let retained_old = old.clone();
        let retained_current = current.clone();
        let task =
            tokio::spawn(
                async move { retained_old.judge("Return the integers from1 to100.").await },
            );
        tokio::task::yield_now().await;
        let started = Instant::now();
        tokio::task::spawn_blocking(shutdown_local_models).await?;
        let shutdown_ms = started.elapsed().as_millis();
        let _ = task.await?;
        assert!(old.judge("Return1.").await.is_empty());
        assert!(retained_current.judge("Return1.").await.is_empty());
        assert!(
            engine(profile.path()).await.is_err(),
            "Orderly shutdown reopened native ownership"
        );
        shutdown_local_models();
        println!(
            "shutdown_all_ms={shutdown_ms} retained_handles_closed=true new_owners_rejected=true"
        );
        drop(old);
        drop(current);
        drop(retained_current);
    }
    println!("production_probe_returning_normally mode={}", args[2]);
    Ok(())
}
