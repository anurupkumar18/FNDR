# Local inference and Files responsiveness evidence

The MiniLM tokenizer pads short queries to128 positions. Processing universally masked trailing columns adds inference work. Full Files search also submitted a duplicate semantic request and held the index mutex while its helper worked.

## Changes measured

- Trim only universally masked trailing columns for the active MiniLM contract. Preserve actual tokens, positions, truncation, dimensions and other contracts.
- Reuse fair foreground/background admission across cloned text engines, with independent Apple/GGUF gates, cooperative existing deadlines, and content-free timing.
- Use the existing words-first/250ms Files hook in full Search; reuse All/Code result requests, retain same-query lexical results on semantic errors and ignore stale replies.
- Separate query-helper ownership from index/search locking; recheck enabled state, generation and current source policy after inference.

## Results

Host: Apple M5 Pro,48GiB RAM. CPU ONNX service benchmark; not whole-app speedup. Sources are committed synthetic persona inputs; no owner captures or profile contents.

| Check | Result |
| --- | --- |
| Paired MiniLM query service median |4.1161 to1.1551ms (3.56x),366 paired observations across122 queries |
| Entire parity corpus |206 inputs,3 alternating repeats; max component error1.63e-7; min cosine0.9999999999996 |
| Memory retrieval |122 cases across3 personas; ranks unchanged after shared-runtime changes;43 development cases also retain original baseline ranks |
| Native Files reference |10/10 text/image/audio/batch comparisons; printed cosine1.00000 |
| Native Files ranking |42 synthetic files,46 vectors,0 failed;20/20 queries first place, including page locations;2 code top1 checks;3 unrelated code refusals |
| Frontend |1059 tests, TypeScript and production build passed |
| Targeted Rust |9 admission +36 inference +19 embedding(real assets included) +109 Files-related tests passed |
| Python comparison checker |29 tests passed |
| Formatting / patch |Changed-file formatting and diff checks passed |

Vector-branch concurrency was discarded: its single-run retrieve p95 was95ms versus93ms with padding alone. No reliable end-to-end latency improvement is claimed from those small differences. Gate/Fake tests establish scheduling and lock behavior; real native interactive throughput still needs its own workload.

The explicit real Qwen busy-context test returned after643ms with zero prompt/output tokens, then its process failed at the known llama.cpp global Metal destructor assertion in ggml-metal-device.m:612 (SIGABRT, cargo exit101). This command is FAILED despite its request assertions passing. This change does not establish safe model unloading or release qualification. Native lifecycle work remains open.

## Reproduce

With the pinned installed model assets available:

```bash
CARGO_BUILD_JOBS=2 cargo run --example embedding_padding_benchmark -- /path/to/minilm-models result.json 3
CARGO_BUILD_JOBS=2 cargo test --lib model_admission -- --test-threads=1
CARGO_BUILD_JOBS=2 cargo test --lib inference::tests -- --test-threads=1
FNDR_EMBED_MODEL_DIR=/path/to/minilm-models CARGO_BUILD_JOBS=2 cargo test --lib embedding::onnx::tests -- --include-ignored --test-threads=1
CARGO_BUILD_JOBS=2 cargo test --lib files:: -- --test-threads=1
```

Run Rust commands from src-tauri. Use repository Make targets for all3 persona retrieval gates and files-helper/files-eval. The Files evaluation uses a new synthetic corpus and disposable indexes; service authorization/concurrency is checked separately from direct ranking. Do not seed a real profile. Test the actual installed artifact separately before a release claim.

Raw paired observations: [2026-11-30-minilm-padding.tsv](2026-11-30-minilm-padding.tsv).

Pinned MiniLM model SHA-256: `759c3cd2b7fe7e93933ad23c4c9181b7396442a2ed746ec7c1d46192c469c46e`; tokenizer: `da0e79933b9ed51798a3ae27893d3c5fa4a201126cef75586296df9b4d2c62a0`.

Pinned Files text SHA-256: `2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135`; media projector: `c4a8a52691ecef40618438928bdf9e68379b854e24166f292592353db0aab64f`; helper `b11461`.

Open question: how much interactive native p95 on the supported minimum-memory Mac is queueing, inference, database work or rendering?
