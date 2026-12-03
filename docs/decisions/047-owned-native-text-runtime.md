# Native text weights need an owner that can finish

The production Qwen trace test passed its request assertions but exited with SIGABRT because the intentionally leaked model left Metal residency sets alive. Repeated engine construction also retained each model's weights.

The cloneable engine now holds an owned worker handle. A persistent native thread owns the model, chat template and context locally; template formatting, tokenization, prefill and decode stay inside that owner. Owned messages and output strings cross its bounded queue. The existing prompts, sampler, generation caps, extraction overflow rule and foreground admission remain. The engine no longer needs its unsafe Send/Sync declarations. Backend initialization is serialized.

Queued cancellation atomically prevents a request from starting. Active cancellation is cooperative between native operations: model loading, formatting, tokenization and one native decode cannot be forcibly interrupted. Actual prefill usage advances only after successful chunks. Controlled requests retain hash/count diagnostics but never write their prompt/output text into optional debug traces, including after cancellation.

Last-handle Drop closes the channel and joins the owner. Orderly Tauri Exit calls a one-way global shutdown registry covering initializing, current and replaced owners, including owners whose clones remain in background tasks. Shutdown closes all owners before joining; no detached cleanup or exit-code suppression is used. An idle owner blocks on its channel and has no periodic polling timer. Join time is observed, not guaranteed.

Real installed Qwen3VL2B tests using synthetic prompts:
- Baseline production trace: request assertions passed, process exit -6/SIGABRT. Candidate: normal exit0, identical prompt SHA, identical output and23/8 prompt/output tokens.
- Cancelled-waiter ownership and held-owner query-expansion deadline both exit0. The latter returns original query after613ms with0prompt/0output tokens while the owner remains held.
- Eight production reloads produce identical output. Loaded RSS is about1,643,680KiB, released warm RSS107,552→107,680KiB (+128KiB over cycles2-7). Predeclared post-warmup growth allowance128MiB passed.
- Per-owner shutdown samples11-16ms. Explicit global shutdown with retained old/current handles returns in20ms, makes both handles refuse further generation, refuses new owners and exits normally. This does not prove every cancellation happened during active native decode.
- 37 ordinary inference tests, three real-weight ignored tests, example build and the main binary typecheck passed. Raw numeric evidence is in [the ownership ledger](../evidence/W06/2026-11-30-native-text-ownership.tsv).

The controlled memory-review entry point shares the existing prompt and repair parser and one cancellation/deadline token. It allows the durable review worker to stop obsolete work without a second inference implementation.

Open: actual packaged app exit, startup/exit race stress, minimum-memory hardware and long-running native decode/Apple helper cancellation still require qualification. Pixel ownership and native teardown are recorded separately in [ADR 052](052-owned-pixel-runtime.md). These text-runtime results do not establish a whole-app speedup or packaged native-VLM lifecycle safety.
