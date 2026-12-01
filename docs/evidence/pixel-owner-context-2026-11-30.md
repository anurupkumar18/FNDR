# Pixel owner context qualification, 2026-11-30

The fixed 32768-token pixel context kept about 5.1 GiB resident after a small request. The owner-local sizing candidate reduced common-case ready and peak RSS by 59.9% to 64.3% while preserving all 127 measured public API parsed outputs. This is a separate candidate on `a55ef7b2c5218277d10f82a3d564fe7a9c69be68`, not a change to the frozen source-correctness branch or an installed app.

## Preregistered contract

The plan was recorded at 2026-11-30 15:03:16 UTC, clarified before the first owner measurement, and frozen at 15:13:47 UTC. The original plan SHA256 is `0b57b47b51163f7261293535ae54bba40dcb05c63e5ae9928a3dfbb3524db279`. Gates were not changed after measurement:

- All processes exit normally; every successful public call has exact full parsed-object, input SHA and prompt SHA parity with the fixed owner; output cap remains 768.
- Common small/desktop/table ready and process peak RSS each fall at least 20%.
- Each corresponding warm request-position median regresses no more than `max(10% of baseline, 100 ms)`. Warm means model/projector loaded; first context allocation, grow and shrink are included, not excluded as setup.
- Same-capacity requests reuse the context. Old context drops before replacement; at most one is live. Eight small-large-small cycles grow post-warm small-ready RSS by at most 128 MiB.
- Malformed input, injected resize failure, cancellation before allocation, after constructor, before prefill and during native prefill recover; targeted unload/reinstall and global shutdown close owners normally.

Three alternating fixed/sized pairs ran the ten-request sequence small, small, desktop, desktop, table, table, large, large, small, small. Three alternating pairs per common fixture ran two calls in separate processes to attribute process peak RSS. One sized stress process ran eight small-large-small cycles and recovery controls. Total: 25 processes, 127 successful public calls, plus expected failing/cancelled controls. The host had 48 GB RAM; other agent builds/model jobs were paused.

## Implementation and compatibility

The owner tokenizes the unchanged prompt and bitmap before allocating a llama context. A checked plan rounds `max(total_tokens, total_positions) + 768 + 256` up to 512, with minimum 2048 and maximum 32768. Measured capacities are 2048, 3072, 3072 and 5632. Equal buckets reuse the native context; changed buckets drop it before allocating, including shrink after large images. There is no idle timer or extra model load.

If the checked reservation cannot fit, or arithmetic is invalid, the candidate uses the original fixed 32768 context and native path. It introduces no new input rejection or truncation. Full output reservation is promised only for fitted plans. Boundary units cover near/over-cap, negative positions and arithmetic overflow, but no real extreme near-cap image was measured. Prompts, bitmap handling, MTMD options, batching, greedy sampler, penalties, parser and the 768 output cap are unchanged.

## Results

| Fixture | Ready fixed/sized MiB | Ready reduction | Peak fixed/sized MiB | Peak reduction |
|---|---:|---:|---:|---:|
| small-shapes.png | 5221.3 / 1861.5 | 64.35% | 5221.8 / 1862.0 | 64.34% |
| desktop-review.png | 5403.9 / 2155.7 | 60.11% | 5404.3 / 2156.1 | 60.10% |
| dense-table.png | 5419.3 / 2170.7 | 59.94% | 5419.7 / 2171.2 | 59.94% |

Ready is process RSS after the request with model/projector and context retained. Peak is the isolated process OS high-water mark. It is not a GPU-only measurement or the whole app footprint.

| Warm mixed sequence position | Fixed median ms | Sized median ms | Gate |
|---|---:|---:|---|
| 0: small first allocation | 1281.02 | 1269.61 | pass |
| 1: small reuse | 1250.28 | 1229.03 | pass |
| 2: desktop grow | 3202.14 | 3226.90 | pass |
| 3: desktop reuse | 3191.15 | 3220.98 | pass |
| 4: table same bucket | 3705.78 | 3554.62 | pass |
| 5: table reuse | 3804.41 | 3454.73 | pass |
| 6: large grow | 12897.15 | 11367.65 | pass |
| 7: large reuse | 12406.10 | 12136.06 | pass |
| 8: small shrink | 1328.82 | 1324.28 | pass |
| 9: small reuse | 1332.16 | 1274.67 | pass |

| Isolated fixture | First request fixed/sized ms | Reuse fixed/sized ms |
|---|---:|---:|
| small-shapes.png | 1266.31 / 1263.51 | 1261.46 / 1227.87 |
| desktop-review.png | 3179.15 / 3171.14 | 3240.50 / 3353.58 |
| dense-table.png | 3459.31 / 3505.68 | 3712.26 / 3788.51 |

All 16 latency gates passed. Some sized calls were slower, including desktop reuse by 113.08 ms (3.49%); this is not a universal speedup claim. Three pairs are bounded qualification, not a population latency estimate. Cold owner/model load is not included in the warm gate.

Eight stress cycles made exactly 17 allocations. Small-ready RSS increased from 2385824 to 2395616 KiB, 9.5625 MiB, below 128 MiB. Other MTMD buffers remain resident: a representative sized process rose from about 1861 MiB small-ready before a large request to 2421 MiB after it. Shrinking KV does not restore the entire process to its initial floor.

All 25 processes exited 0. Held cancellation boundaries recovered; cancellation immediately before prefill did not increment the prefill counter. Active native prefill took 10918.30 ms to reach cancellation. Constructors and native prefill remain synchronous and uninterruptible until their next boundary. Allocation failure was injected before the constructor; this is not an actual OOM test.

Targeted delete/reinstall used a real temporary profile and real models directory with per-file symlinks. It unlinked only the temporary main-model symlink, rejected calls through the closed retained owner, then recreated that symlink and loaded again. Installed files were read only. Their pinned byte lengths and SHA256 values were unchanged after all runs.

## Pinned inputs and reproducibility

| Asset | Bytes | SHA256 |
|---|---:|---|
| Qwen3VL-2B-Instruct-Q4_K_M.gguf | 1107409952 | `089d75c52f4b7ffc56ba998ffc50aae89fcafc755f9e7208aacca281dca6c2ae` |
| mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf | 445053216 | `f9a68fabba69c3b81e153367b2c7521030b0fa8bb0de400c9599c8e6725f9c82` |

The matching official bundle revision is `52d6c8ffea26cc873ac5ad116f8631268d7eb503` in `Qwen/Qwen3-VL-2B-Instruct-GGUF`. No weights are committed. Synthetic PNGs and their hashes/frozen facts are in `src-tauri/tests/fixtures/pixel_context/manifest.tsv`.

- [25-process ledger](pixel-owner-context-processes-2026-11-30.tsv) records cold owner load, post-shutdown RSS, process peak, total allocations and normal exits. Cold owner load includes the initial fixed context for the control; the sized owner defers its first allocation to the first request, which is included in the warm gate. Post-shutdown RSS is not an AI-ready footprint.
- [127-sample ledger](pixel-owner-context-samples-2026-11-30.tsv) includes every output/input/prompt hash, request time, ready RSS, capacity, context counts and per-process exit/peak.
- [Full parsed outputs](pixel-owner-context-outputs-2026-11-30.md) contains one complete object per fixture. Exact parity preserves existing factual errors, including the incorrect shape count. No accuracy improvement is claimed.
- [Fixed control patch](pixel-owner-context-fixed-control-2026-11-30.md) makes the a55 control reproducible with the same harness.

Build the explicit ignored test with `cargo test --locked --lib --no-run`. Set `FNDR_PIXEL_TEST_MODEL` and `FNDR_PIXEL_TEST_PROJECTOR` to the pinned existing files, `FNDR_PIXEL_OWNER_FIXTURES` to the absolute fixture directory, `FNDR_PIXEL_OWNER_VARIANT=sized`, and `FNDR_PIXEL_OWNER_MODE=paired`. Run the copied test binary with `inference::image_semantics::pixel_worker::context_owner_probe::native_pixel_public_owner_context_probe --ignored --exact --nocapture --test-threads=1`. Use fresh processes and the alternating pair order fixed/sized, sized/fixed, fixed/sized. For isolated cases use mode `case` and `FNDR_PIXEL_OWNER_CASE` equal to the fixture filename. For stress use mode `stress`; supply `FNDR_PIXEL_OWNER_EXPECTED` as a temporary JSON mapping fixture filenames to fixed `parsed_sha256` values from the ledger. The ignored test requires explicit assets and never downloads them.

| Frozen component | SHA256 |
|---|---|
| `impl-pixel-context-owner/src-tauri/src/inference/pixel_worker.rs` | `6ff03dd8ae63afe3cc0ce67d3993b528efa5b95814fdc1dc76157839795ac49f` |
| `impl-pixel-context-owner/src-tauri/src/inference/pixel_owner_context_probe.rs` | `7cc979f6152ec4fc7157db40f6c31da5a9d4bf2453c5b63f0a248df51384b126` |
| `impl-pixel-context-owner-baseline/src-tauri/src/inference/pixel_worker.rs` | `cfcba3cb6af0c2f640a9722be656e1450c421bfbae99b083af0fc93d7e65bb52` |
| `impl-pixel-context-owner-baseline/src-tauri/src/inference/pixel_owner_context_probe.rs` | `7cc979f6152ec4fc7157db40f6c31da5a9d4bf2453c5b63f0a248df51384b126` |
| `run-pixel-owner-context.py` | `9574a16fb5f3c7fac7e5ffe2b5338db9b31df67df6fd793380c69cbaba629b20` |
| fixed copied native test binary | `8bbab8f183150d1d78f62baa0ed47ba89a96380409bcbf670786f316cbdb3c9c` |
| sized copied native test binary | `936f4fb65ca688008825bd0750d6961f39ba26266ca55540ac971736b4f81f47` |

Targeted rustfmt checks and diff whitespace checks passed before source/binary freeze. The copied sized binary passed 103 inference unit tests (10 ignored). `cargo check --locked --bin fndr` passed; its first attempt failed because the isolated worktree lacked frontendDist, then passed with the existing built frontend linked in. These checks do not imply hosted CI or packaged-app validation.

## Decision and remaining boundary

Retain this narrow production candidate for a separate dependent draft review. Do not change the frozen base, install it, or infer 8 GB suitability. Real near-cap fallback, a pressured host with concurrent text models, longer running heterogeneous workloads and packaged-app shutdown remain outside this measurement. The performance change keeps input/output semantics fixed; whether these savings are sufficient on the smallest supported host remains open.
