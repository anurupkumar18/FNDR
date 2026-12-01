//! Real public-API owner qualification; runs only with explicit synthetic assets.
use super::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

static FALLBACKS: AtomicUsize = AtomicUsize::new(0);
pub(super) fn fallback() {
    FALLBACKS.fetch_add(1, Ordering::SeqCst);
}
static CREATED: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static PREFILLS: AtomicUsize = AtomicUsize::new(0);
pub(super) fn prefill_started() {
    PREFILLS.fetch_add(1, Ordering::SeqCst);
}
static PHASE: AtomicUsize = AtomicUsize::new(0);
static HOLD: AtomicUsize = AtomicUsize::new(0);
static FAIL: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<(usize, i32, u32)> = Mutex::new((0, 0, 0));
static PROMPT: Mutex<String> = Mutex::new(String::new());
pub(super) fn prompt(text: &str) {
    *PROMPT.lock() = hash(text.as_bytes());
}
pub(super) fn created(capacity: u32) {
    assert_eq!(
        ACTIVE.fetch_add(1, Ordering::SeqCst),
        0,
        "two live native contexts"
    );
    CREATED.fetch_add(1, Ordering::SeqCst);
    LAST.lock().2 = capacity;
}
pub(super) fn dropped() {
    assert_eq!(ACTIVE.fetch_sub(1, Ordering::SeqCst), 1);
}
pub(super) fn input(tokens: usize, positions: i32, capacity: u32) {
    *LAST.lock() = (tokens, positions, capacity);
}
pub(super) fn boundary(phase: usize) {
    PHASE.store(phase, Ordering::SeqCst);
    while HOLD.load(Ordering::SeqCst) == phase {
        thread::sleep(Duration::from_millis(1));
    }
}
pub(super) fn before_allocate() -> Result<(), String> {
    assert_eq!(
        ACTIVE.load(Ordering::SeqCst),
        0,
        "old context must drop before allocation"
    );
    if FAIL.swap(false, Ordering::SeqCst) {
        Err("injected_context_allocation_failure".into())
    } else {
        Ok(())
    }
}
fn rss() -> u64 {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
async fn call(profile: &Path, fixture: &Path) -> Result<super::ImageSemanticInsight, String> {
    crate::inference::extract_image_semantics(
        std::fs::read(fixture).unwrap(),
        fixture.file_name().unwrap().to_str().unwrap(),
        crate::inference::ImageImportSource::FilePicker,
        profile.to_path_buf(),
    )
    .await
}
async fn sample(profile: &Path, fixture: &Path, index: usize, expected: Option<&Value>) -> Value {
    PHASE.store(0, Ordering::SeqCst);
    let started = Instant::now();
    let result = call(profile, fixture).await.unwrap();
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    let rendered = format!("{result:?}");
    let parsed_sha = hash(rendered.as_bytes());
    let name = fixture.file_name().unwrap().to_str().unwrap();
    if let Some(expected) = expected {
        assert_eq!(
            expected[name].as_str(),
            Some(parsed_sha.as_str()),
            "full parsed output changed"
        );
    }
    let (tokens, positions, capacity) = *LAST.lock();
    assert!(tokens + 768 <= capacity as usize);
    assert!(positions >= 0 && positions as usize + 768 <= capacity as usize);
    let value = json!({"index":index,"fixture":name,"input_sha256":hash(&std::fs::read(fixture).unwrap()),"prompt_sha256":PROMPT.lock().clone(),"parsed_sha256":parsed_sha,"parsed":rendered,"elapsed_ms":elapsed,"ready_rss_kib":rss(),"input_tokens":tokens,"input_positions":positions,"capacity":capacity,"output_cap":768,"compatibility_fallbacks":FALLBACKS.load(Ordering::SeqCst),"allocations":CREATED.load(Ordering::SeqCst),"active_contexts":ACTIVE.load(Ordering::SeqCst)});
    println!("PIXEL_OWNER_RESULT {value}");
    value
}
async fn wait_idle(worker: &PixelWorker) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while worker.busy.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "owner failed to reach cancellation boundary"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}
async fn cancel_at(profile: &Path, fixture: &Path, phase: usize, hold: bool) {
    PHASE.store(0, Ordering::SeqCst);
    if hold {
        HOLD.store(phase, Ordering::SeqCst);
    }
    let profile_owned = profile.to_path_buf();
    let fixture_owned = fixture.to_path_buf();
    let task = tokio::spawn(async move { call(&profile_owned, &fixture_owned).await });
    let deadline = Instant::now() + Duration::from_secs(60);
    while PHASE.load(Ordering::SeqCst) != phase {
        assert!(Instant::now() < deadline, "native phase not reached");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    if !hold {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let started = Instant::now();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    HOLD.store(0, Ordering::SeqCst);
    let owner = PixelWorker::instance(profile).unwrap();
    wait_idle(&owner).await;
    println!(
        "PIXEL_OWNER_CANCEL {}",
        json!({"phase":phase,"held_boundary":hold,"boundary_wait_ms":started.elapsed().as_secs_f64()*1000.0,"allocations":CREATED.load(Ordering::SeqCst),"active_contexts":ACTIVE.load(Ordering::SeqCst)})
    );
}
#[test]
#[ignore = "real public API; explicit pinned assets, fixtures and mode required"]
fn native_pixel_public_owner_context_probe() {
    let model = PathBuf::from(std::env::var("FNDR_PIXEL_TEST_MODEL").unwrap());
    let projector = PathBuf::from(std::env::var("FNDR_PIXEL_TEST_PROJECTOR").unwrap());
    let fixtures = PathBuf::from(std::env::var("FNDR_PIXEL_OWNER_FIXTURES").unwrap());
    let mode = std::env::var("FNDR_PIXEL_OWNER_MODE").unwrap();
    let variant = std::env::var("FNDR_PIXEL_OWNER_VARIANT").unwrap();
    let expected = std::env::var("FNDR_PIXEL_OWNER_EXPECTED")
        .ok()
        .map(|p| serde_json::from_str::<Value>(&std::fs::read_to_string(p).unwrap()).unwrap());
    let profile = tempfile::tempdir().unwrap();
    let models = profile.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let main = models.join(crate::inference::model_config::MULTIMODAL_MODEL_FILENAME);
    std::os::unix::fs::symlink(&model, &main).unwrap();
    std::os::unix::fs::symlink(
        &projector,
        models.join("mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf"),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let start = Instant::now();
    let owner = PixelWorker::instance(profile.path()).unwrap();
    println!(
        "PIXEL_OWNER_READY {}",
        json!({"variant":variant,"elapsed_ms":start.elapsed().as_secs_f64()*1000.0,"rss_kib":rss(),"allocations":CREATED.load(Ordering::SeqCst)})
    );
    runtime.block_on(async {
        if mode=="paired" || mode=="case" {
            let sequence = if mode=="case" {
                let case=std::env::var("FNDR_PIXEL_OWNER_CASE").unwrap();
                vec![case.clone(),case]
            } else {
                ["small-shapes.png","small-shapes.png","desktop-review.png","desktop-review.png","dense-table.png","dense-table.png","large-grid.png","large-grid.png","small-shapes.png","small-shapes.png"].map(str::to_string).to_vec()
            };
            let mut previous=None;
            for (index,name) in sequence.into_iter().enumerate() {
                let result=sample(profile.path(),&fixtures.join(name),index,expected.as_ref()).await;
                if let Some((capacity,count))=previous {
                    if result["capacity"].as_u64().unwrap()==capacity {
                        assert_eq!(result["allocations"].as_u64().unwrap(),count,"same bucket allocated again");
                    }
                }
                previous=Some((result["capacity"].as_u64().unwrap(),result["allocations"].as_u64().unwrap()));
            }
            if variant=="sized" && mode=="paired" { assert_eq!(CREATED.load(Ordering::SeqCst),4); } else { assert_eq!(CREATED.load(Ordering::SeqCst),1); }
        } else if mode=="stress" {
            assert_eq!(variant,"sized");
            let mut small_rss=Vec::new();
            for cycle in 0..8 {
                for (offset,name) in ["small-shapes.png","large-grid.png","small-shapes.png"].into_iter().enumerate() {
                    let result=sample(profile.path(),&fixtures.join(name),cycle*3+offset,expected.as_ref()).await;
                    if offset==2 { small_rss.push(result["ready_rss_kib"].as_u64().unwrap()); assert_eq!(result["capacity"],2048); }
                }
            }
            assert!(small_rss[7].saturating_sub(small_rss[0])<=128*1024,"post-warm RSS grew beyond 128MiB");
            println!("PIXEL_OWNER_STRESS {}",json!({"cycles":8,"small_ready_rss_kib":small_rss,"allocations":CREATED.load(Ordering::SeqCst)}));
            assert_eq!(CREATED.load(Ordering::SeqCst),17);
            let bad=crate::inference::extract_image_semantics(b"bad".to_vec(),"bad.png",crate::inference::ImageImportSource::FilePicker,profile.path().to_path_buf()).await.unwrap_err();assert!(bad.contains("bitmap"));
            sample(profile.path(),&fixtures.join("small-shapes.png"),100,expected.as_ref()).await;
            FAIL.store(true,Ordering::SeqCst);
            assert!(call(profile.path(),&fixtures.join("large-grid.png")).await.unwrap_err().contains("injected_context_allocation_failure"));
            assert_eq!(ACTIVE.load(Ordering::SeqCst),0);
            sample(profile.path(),&fixtures.join("small-shapes.png"),101,expected.as_ref()).await;
            let before=CREATED.load(Ordering::SeqCst);
            cancel_at(profile.path(),&fixtures.join("large-grid.png"),1,true).await;
            assert_eq!(CREATED.load(Ordering::SeqCst),before,"cancel before allocation must not allocate");
            sample(profile.path(),&fixtures.join("small-shapes.png"),102,expected.as_ref()).await;
            cancel_at(profile.path(),&fixtures.join("large-grid.png"),2,true).await;
            sample(profile.path(),&fixtures.join("small-shapes.png"),103,expected.as_ref()).await;
            let before_prefill=PREFILLS.load(Ordering::SeqCst);
            cancel_at(profile.path(),&fixtures.join("large-grid.png"),3,true).await;
            assert_eq!(PREFILLS.load(Ordering::SeqCst),before_prefill,"cancelled request entered prefill");
            sample(profile.path(),&fixtures.join("small-shapes.png"),106,expected.as_ref()).await;
            cancel_at(profile.path(),&fixtures.join("large-grid.png"),3,false).await;
            sample(profile.path(),&fixtures.join("small-shapes.png"),104,expected.as_ref()).await;
            let deleting=unload_for_delete(&main).unwrap();assert!(!loaded());assert!(owner.run(vec![],"closed".into(),Arc::new(AtomicBool::new(false))).is_err());
            std::fs::remove_file(&main).unwrap();drop(deleting);assert!(PixelWorker::instance(profile.path()).is_err());
            std::os::unix::fs::symlink(&model,&main).unwrap();
            sample(profile.path(),&fixtures.join("small-shapes.png"),105,expected.as_ref()).await;
        } else { panic!("unknown mode"); }
    });
    crate::inference::shutdown_local_models();
    assert!(!loaded());
    assert_eq!(ACTIVE.load(Ordering::SeqCst), 0);
    assert!(PixelWorker::instance(profile.path()).is_err());
    println!(
        "PIXEL_OWNER_RELEASE {}",
        json!({"variant":variant,"rss_kib":rss(),"allocations":CREATED.load(Ordering::SeqCst),"normal_shutdown":true})
    );
}
